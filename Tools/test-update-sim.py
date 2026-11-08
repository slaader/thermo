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
        if ONLY and ONLY not in name and not name.startswith('publish: release'):  # fixtures  # the release is the client tests' fixture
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
# The clone must not carry the real release tags (v0.7.1, v0.7.2, …): the simulated releases below
# reuse those versions, and publish-release.sh refuses a tag that exists on another commit.
for _tag in run(['git', 'tag', '-l'], cwd=REPO).stdout.split():
    run(['git', 'tag', '-d', _tag], cwd=REPO)
OLD_REV = run(['git', 'rev-parse', 'HEAD'], cwd=REPO).stdout.strip()
(REPO / 'Config/UpdatePublicKeys.txt').write_text('# test key\n' + PUB + '\n')
(REPO / 'Config/Version.txt').write_text('0.7.1\n')
(REPO / 'Config/BuildNumber.txt').write_text('100\n')
cl = (REPO / 'CHANGELOG.md').read_text()
i = cl.index('\n## [') + 1
(REPO / 'CHANGELOG.md').write_text(cl[:i] + '## [0.7.1] - 2026-11-08 (build 100)\n\n### Fixed\n- Simulated release.\n\n' + cl[i:])
run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.invalid', 'commit', '-qam', 'test release 0.7.1'], cwd=REPO)
NEW_REV = run(['git', 'rev-parse', 'HEAD'], cwd=REPO).stdout.strip()


def forge(dst, version, build, revision, keys, helper_tag=None, receipt=True, root_tag=None):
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
    if root_tag:  # different root tools: thermo-update-root bytes and install-collector.sh
        run(['codesign', '--force', '--identifier', f'cz.sgdovin.Thermo.update-root.{root_tag}', '--sign', '-', dst / 'Contents/Helpers/thermo-update-root'])
        with open(dst / 'Contents/Resources/install-collector.sh', 'a') as f:
            f.write(f'\n# variant {root_tag}\n')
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
FEED_SAME = WORK / 'feed-same-helpers'  # same release without a helper change (detached coordinator tests)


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


@case('publish: release without helper change (fixture for detached tests)')
def _():
    same = forge(WORK / 'apps/same/Thermo.app', '0.7.1', 100, NEW_REV, [PUB])
    r = publish(same, out=FEED_SAME)
    check(r.returncode == 0, r.stderr + r.stdout)


def clone_variant(files, label):
    """Commit changed files in the clone, return the new revision (reset afterwards with reset_clone)."""
    for name, text in files.items():
        (REPO / name).write_text(text)
    run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.invalid', 'commit', '-qam', label], cwd=REPO)
    return run(['git', 'rev-parse', 'HEAD'], cwd=REPO).stdout.strip()


def reset_clone():
    run(['git', 'reset', '-q', '--hard', NEW_REV], cwd=REPO)


def no_artefacts(out):
    return not (out / 'stable.json').exists() and not (out / 'releases' / '100').exists()


@case('publish: the client validator rejects bad URLs, keys and sizes before any artefact is written')
def _():
    out = WORK / 'feed-badurl'
    r = publish(NEW, '--key-file', KEY, '--base-url', 'http://mini-server.example/thermo', out=out)
    check(r.returncode != 0 and 'https' in r.stderr and no_artefacts(out), 'http base url: ' + r.stderr)
    r = publish(NEW, '--key-file', KEY, '--base-url', 'https://bad host/thermo', out=out)
    check(r.returncode != 0 and 'client rejects' in r.stderr and 'invalid url' in r.stderr and no_artefacts(out), 'bad url: ' + r.stderr)
    try:
        rev = clone_variant({'Config/UpdatePublicKeys.txt': '# test\n' + PUB + '\nnot-a-key\n'}, 'bad key')
        app = forge(WORK / 'apps/badkey/Thermo.app', '0.7.1', 100, rev, [PUB, 'not-a-key'])
        out = WORK / 'feed-badkey'
        r = publish(app, out=out)
        check(r.returncode != 0 and 'client rejects' in r.stderr and 'invalid keys' in r.stderr and no_artefacts(out), 'bad key: ' + r.stderr)
    finally:
        reset_clone()
    try:
        cl = (REPO / 'CHANGELOG.md').read_text()
        rev = clone_variant({'CHANGELOG.md': cl.replace('- Simulated release.', '- ' + 'x' * 17000)}, 'huge notes')
        app = forge(WORK / 'apps/bignotes/Thermo.app', '0.7.1', 100, rev, [PUB])
        out = WORK / 'feed-bignotes'
        r = publish(app, out=out)
        check(r.returncode != 0 and 'notes too long' in r.stderr and no_artefacts(out), 'notes: ' + r.stderr)
    finally:
        reset_clone()
    # The validator itself (shared client code) on the good release:
    keys = WORK / 'keys.txt'
    keys.write_text(PUB + '\n')
    r = run([THERMO, 'update', '_validate-feed', '--envelope', FEED / 'stable.json', '--keys', keys, '--archive', FEED / 'releases/100/Thermo-0.7.1-100.zip', '--expect-build', '100'])
    check(r.returncode == 0, r.stdout + r.stderr)
    r = run([THERMO, 'update', '_validate-feed', '--envelope', FEED / 'stable.json', '--keys', keys, '--archive', FEED_SAME / 'releases/100/Thermo-0.7.1-100.zip'])
    check(r.returncode == 12, 'wrong archive accepted: ' + r.stderr)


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


def consistent(p, label, same=False):
    b = build_of(p / 'Thermo.app')
    check(b in (99, 100), f'{label}: Thermo.app build {b}')
    want = NEW_HELPERS if b == 100 and not same else OLD_HELPERS
    check(helpers(p) in (None, want) if b == 99 else helpers(p) == want, f'{label}: helpers {helpers(p)} do not match build {b}')
    s = state(p)
    check(s is None or s['phase'] == 'done', f'{label}: journal still pending: {s and s["phase"]} {s and s.get("message")}')
    check(daemons(p) != 'stopped', f'{label}: simulated collectors are stopped')
    return b


def daemons(p):
    """Simulated collector daemon state kept by the root installer (absent = never touched = running)."""
    f = p / 'root/daemons'
    return f.read_text().strip() if f.exists() else 'running'


def prep_root(p, sim):
    """Create the simulated root (<prefix>/root) without changing anything else (refused for lack of sudo)."""
    r = thermo('update', 'apply', '--yes', '--test-no-sudo', *sim)
    check(r.returncode == 11 and (p / 'root/.thermo-simulation-root').exists(), f'prep: {r.returncode} {r.stderr}')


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


@case('`thermo update` without --yes installs without asking (0.7.1); --yes is a no-op')
def _():
    p, sim = fresh()
    r = thermo('update', '--no-detach', *sim)  # no --yes, stdin not a terminal: must not ask or refuse
    check(r.returncode == 0 and build_of(p / 'Thermo.app') == 100, f'{r.returncode} {r.stdout}{r.stderr}')
    check('[y/N]' not in r.stdout and 'add --yes' not in r.stderr, 'prompted')
    r = thermo('update', '--yes', '--no-detach', *sim)
    check(r.returncode == 0 and 'Up to date' in r.stdout, f'--yes no-op: {r.returncode} {r.stdout}{r.stderr}')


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


@case('no sudoers rule: exit 11 before any change; guidance installs the rule')
def _():
    p, sim = fresh()
    for extra in (['--no-detach'], []):  # coordinator guard, and the CLI's own preflight before launching
        r = thermo('update', 'apply', '--yes', *extra, '--test-no-sudo', *sim)
        check(r.returncode == 11, f'{extra}: {r.returncode} {r.stdout}{r.stderr}')
        out = r.stdout + r.stderr
        check('sudoers rule' in out and 'install-local.sh' in out and 'THERMO_INSTALL_SUDOERS=1' in out, out)
        check('install-helpers' not in out and 'install-collector.sh' not in out, 'manual command installs helpers: ' + out)
        check(build_of(p / 'Thermo.app') == 99 and state(p) is None and helpers(p) in (None, OLD_HELPERS), 'mutated')
    check(not list((p / '.thermo-updates/runs').glob('*.plist')) if (p / '.thermo-updates/runs').exists() else True, 'a coordinator job was started')


@case('helper change with the sudoers rule runs detached; the rollback after a slow failing start still restores the helpers')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--test-fail-health', '--test-health-delay', '3', *sim)
    check(r.returncode == 13, r.stdout + r.stderr)
    check(consistent(p, 'rule') == 99 and helpers(p) == OLD_HELPERS, 'rollback')


@case('authorisation that is only a cached sudo ticket (valid at start, expiring after the helper install) is refused up front')
def _():
    for extra in (['--no-detach'], []):
        p, sim = fresh()
        r = thermo('update', 'apply', '--yes', *extra, '--test-sudo-ticket-only', '--test-fail-health', *sim)
        check(r.returncode == 11 and 'cached sudo ticket does not count' in r.stdout + r.stderr, f'{extra}: {r.returncode} {r.stdout}{r.stderr}')
        check(build_of(p / 'Thermo.app') == 99 and state(p) is None and helpers(p) in (None, OLD_HELPERS), 'changed something')
    # Why: honouring the ticket (the round-2 behaviour, `sudo -n`) installs the helpers and the
    # rollback then finds the ticket expired → exit 16, old app with new helpers.
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-sudo-ticket-only', '--test-sudo-honour-ticket', '--test-fail-health', *sim)
    check(r.returncode == 16 and build_of(p / 'Thermo.app') == 99 and helpers(p) == NEW_HELPERS, f'emulated old behaviour: {r.returncode} {helpers(p)}')


@case('helpers installed out of band + no sudo: refused before any change (no exit 16 half state); with sudo the rollback restores them')
def _():
    p, sim = fresh()
    prep_root(p, sim)
    m = run([APP / 'Contents/Helpers/thermo-update-root', 'install-helpers', '--envelope', FEED / 'stable.json',
             '--trace', NEW / 'Contents/Helpers/thermo-trace', '--agent', NEW / 'Contents/Helpers/thermo-agent',
             '--trace-sha', NEW_HELPERS[0], '--agent-sha', NEW_HELPERS[1], '--uid', str(os.getuid()), '--sim-root', p / 'root'])
    check(m.returncode == 0 and helpers(p) == NEW_HELPERS, f'out-of-band install: {m.returncode} {m.stdout}{m.stderr}')
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-no-sudo', '--test-fail-health', *sim)
    check(r.returncode == 11, f'reviewer repro must now be refused: {r.returncode} {r.stdout}{r.stderr}')
    check(build_of(p / 'Thermo.app') == 99 and state(p) is None and helpers(p) == NEW_HELPERS, 'changed something')
    r = run([THERMO, 'update', '_run', '--mode', 'install', '--run-id', 'direct-1', '--expect-build', '100', '--test-no-sudo', *map(str, sim)])
    check(r.returncode == 11, f'coordinator guard: {r.returncode} {r.stdout}{r.stderr}')
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-fail-health', *sim)
    check(r.returncode == 13, r.stdout + r.stderr)
    check(consistent(p, 'out-of-band') == 99 and helpers(p) == OLD_HELPERS, f'helpers after rollback: {helpers(p)}')


ROOT_CRASH_POINTS = ['journal', 'snapshot-copy', 'snapshot-rename', 'bootout', 'install-trace', 'installed', 'committed', 'prune']


def root_call(p, *args, crash=None, fail=None):
    env = dict(os.environ, PATH='/usr/bin:/bin:/usr/sbin:/sbin')
    if crash:
        env['THERMO_SIM_ROOT_CRASH'] = crash
    if fail:
        env['THERMO_SIM_ROOT_FAIL'] = fail
    return run([APP / 'Contents/Helpers/thermo-update-root', *args, '--sim-root', p / 'root'], env=env)


def install_b(p, **kw):
    return root_call(p, 'install-helpers', '--envelope', FEED / 'stable.json', '--trace', NEW / 'Contents/Helpers/thermo-trace',
                     '--agent', NEW / 'Contents/Helpers/thermo-agent', '--trace-sha', NEW_HELPERS[0], '--agent-sha', NEW_HELPERS[1], '--uid', str(os.getuid()), **kw)


def restore(p, pair, **kw):
    return root_call(p, 'restore-helpers', '--trace-sha', pair[0], '--agent-sha', pair[1], '--uid', str(os.getuid()), **kw)


def add_fake_pairs(p, n):
    """Extra verified pairs in the simulated store, so that pruning has something to remove."""
    j = json.loads((p / 'root/update/journal.json').read_text()) if (p / 'root/update/journal.json').exists() else {'verified': []}
    for i in range(n):
        d = WORK / f'fake-{_n[0]}-{i}'
        d.mkdir()
        (d / 'thermo-trace').write_bytes(os.urandom(64))
        (d / 'thermo-agent').write_bytes(os.urandom(64))
        pid = sha(d / 'thermo-trace') + '-' + sha(d / 'thermo-agent')
        (p / 'root/update/pairs').mkdir(parents=True, exist_ok=True)
        shutil.copytree(d, p / 'root/update/pairs' / pid)
        j['verified'].append(pid)
    (p / 'root/update/journal.json').write_text(json.dumps(j))


@case('root installer: killed at every point inside helper installation and snapshot rotation, the old pair stays restorable')
def _():
    for point in ROOT_CRASH_POINTS:
        for op in ('install', 'restore'):
            p, sim = fresh()
            prep_root(p, sim)
            label = f'{op} crash at {point}'
            if op == 'restore':  # B active and verified, A stored: interrupt the way back
                check(install_b(p).returncode == 0, label + ': setup install')
                add_fake_pairs(p, 2)
                r = restore(p, OLD_HELPERS, crash=point)
                first, back = OLD_HELPERS, NEW_HELPERS
            else:
                add_fake_pairs(p, 2)
                r = install_b(p, crash=point)
                first, back = NEW_HELPERS, OLD_HELPERS
            if r.returncode != 70:
                check(r.returncode == 0, f'{label}: {r.returncode} {r.stderr}')
                continue
            # Recovery path 1: return to the pair that was active before the interrupted operation.
            r = restore(p, back)
            check(r.returncode == 0 and helpers(p) == back, f'{label}: restoring the previous pair failed: {r.returncode} {r.stderr}')
            # Recovery path 2: the interrupted operation can be repeated, and undone again.
            r = install_b(p) if op == 'install' else restore(p, OLD_HELPERS)
            check(r.returncode == 0 and helpers(p) == first, f'{label}: retry failed: {r.returncode} {r.stderr}')
            r = restore(p, back)
            check(r.returncode == 0 and helpers(p) == back, f'{label}: second way back failed: {r.returncode} {r.stderr}')
            st = json.loads(root_call(p, 'status').stdout)
            check(st['pending'] is None, f'{label}: root journal still pending')
            check(daemons(p) == 'running', f'{label}: collectors left stopped')


@case('root installer: collectors stopped with unchanged binaries (killed between bootout and replacement) are restarted by restore')
def _():
    for op in ('install', 'restore'):
        p, sim = fresh()
        prep_root(p, sim)
        if op == 'restore':
            check(install_b(p).returncode == 0, 'setup')
            r, active = restore(p, OLD_HELPERS, crash='bootout'), NEW_HELPERS
        else:
            r, active = install_b(p, crash='bootout'), OLD_HELPERS
        check(r.returncode == 70 and helpers(p) == active and daemons(p) == 'stopped', f'{op}: setup {r.returncode} {daemons(p)}')
        # The matching hashes are not "unchanged" while the collectors are down: reconcile.
        r = restore(p, active)
        check(r.returncode == 0 and 'restarted' in r.stdout and daemons(p) == 'running' and helpers(p) == active, f'{op}: restore {r.returncode} {r.stdout}{r.stderr}')
        r = restore(p, active)  # repeated recovery / the printed manual restore: now a plain no-op
        check(r.returncode == 0 and 'unchanged' in r.stdout, f'{op}: repeat {r.returncode} {r.stderr}')
    # the same through install-helpers when the signed pair is already active
    p, sim = fresh()
    prep_root(p, sim)
    check(install_b(p).returncode == 0, 'install')
    (p / 'root/daemons').write_text('stopped\n')
    r = install_b(p)
    check(r.returncode == 0 and 'restarted' in r.stdout and daemons(p) == 'running', f'install-helpers reconcile: {r.returncode} {r.stderr}')


@case('root installer: the accepted build is the floor before helpers change; an interrupted install keeps it')
def _():
    m = json.loads(base64.b64decode(json.loads((FEED / 'stable.json').read_text())['manifest']))
    m.update(build=98, version='0.6.9', helpers={'traceSha256': OLD_HELPERS[0], 'agentSha256': OLD_HELPERS[1]})
    old_manifest = WORK / 'manifest-98.json'
    old_manifest.write_text(json.dumps(m))
    old_env = WORK / 'envelope-98.json'
    old_env.write_text(run(['swift', ROOT / 'Tools/release-key.swift', 'seal', old_manifest, '--key-file', KEY]).stdout)
    for point in ROOT_CRASH_POINTS:
        p, sim = fresh()
        prep_root(p, sim)
        r = install_b(p, crash=point)
        if r.returncode not in (0, 70):
            raise AssertionError(f'{point}: {r.returncode} {r.stderr}')
        floor = (p / 'root/update/floor').read_text().strip() if (p / 'root/update/floor').exists() else '0'
        check(floor == '100', f'{point}: floor {floor} after an interrupted install of build 100')
        r = root_call(p, 'install-helpers', '--envelope', old_env, '--trace', OLD / 'Contents/Helpers/thermo-trace', '--agent', OLD / 'Contents/Helpers/thermo-agent',
                      '--trace-sha', OLD_HELPERS[0], '--agent-sha', OLD_HELPERS[1], '--uid', str(os.getuid()))
        check(r.returncode == 3 and 'older than helper build 100' in r.stderr, f'{point}: signed build 98 accepted: {r.returncode} {r.stderr}')


@case('root installer: failed verification after install keeps the old pair (nothing deleted)')
def _():
    p, sim = fresh()
    prep_root(p, sim)
    r = install_b(p, fail='verify-after-install')
    check(r.returncode == 4, r.stderr)
    r = restore(p, OLD_HELPERS)
    check(r.returncode == 0 and helpers(p) == OLD_HELPERS, f'{r.returncode} {r.stderr}')


@case('coordinator: root installer killed mid-operation ⇒ rollback restores the old pair (exit 1, never 16)')
def _():
    for point in ROOT_CRASH_POINTS + ['verify']:
        p, sim = fresh()
        extra = ['--test-root-fail-verify'] if point == 'verify' else ['--test-root-crash', point]
        r = thermo('update', 'apply', '--yes', '--no-detach', *extra, *sim)
        check(r.returncode in (0, 1), f'{point}: exit {r.returncode} {r.stdout}{r.stderr}')
        b = consistent(p, point)
        check(b == (100 if r.returncode == 0 else 99), f'{point}: build {b} for exit {r.returncode}')


@case('quarantine is applied by recovery too (interrupted and retried rollbacks)')
def _():
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-fail-health', '--test-inject', 'crash-after:undo-start-agent', *sim)
    check(r.returncode == 70, r.stdout + r.stderr)
    check(thermo('update', 'status', *sim[:3]).returncode == 0, 'status')
    r = thermo('update', 'check', *sim, '--json')
    check(json.loads(r.stdout)['status'] == 'quarantined', 'interrupted rollback: ' + r.stdout)
    p, sim = fresh()
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-fail-health', '--test-root-fail-restore', *sim)
    check(r.returncode == 16, r.stdout + r.stderr)
    check(json.loads(thermo('update', 'check', *sim, '--json').stdout)['status'] == 'quarantined', 'pending rollback not quarantined')
    check(thermo('update', 'status', *sim[:3]).returncode == 0, 'retry')
    check(json.loads(thermo('update', 'check', *sim, '--json').stdout)['status'] == 'quarantined', 'retried rollback lost the quarantine')
    # a crash between the journal and policy.json: a later coordinator start re-applies it
    (p / '.thermo-updates/policy.json').unlink()
    thermo('update', 'status', *sim[:3])
    check(json.loads(thermo('update', 'check', *sim, '--json').stdout)['status'] == 'available', 'status alone does not run the coordinator')
    r = thermo('update', 'apply', '--yes', '--no-detach', '--test-fail-health', *sim)
    check(r.returncode == 0 and 'quarantined' in r.stdout, 'coordinator start must re-apply the last policy: ' + r.stdout + r.stderr)


@case('journal writes failing (disk full) never wedge recovery: later update and rollback work')
def _():
    for inject in ('fail:journal-write', 'fail:journal-write@committing', 'fail:journal-write@done', 'fail:journal-write@undo_started'):
        p, sim = fresh()
        extra = ['--test-fail-health'] if 'undo' in inject else []
        r = thermo('update', 'apply', '--yes', '--no-detach', '--test-inject', inject, *extra, *sim)
        check((p / 'Thermo.app').is_dir(), f'{inject}: no app')
        s1 = thermo('update', 'status', *sim[:3], '--json')
        check(s1.returncode == 0, f'{inject}: status {s1.returncode} {s1.stdout}')
        b = consistent(p, inject)
        check(b == 99 or build_of(p / '.thermo-backup/Thermo-previous.app') == 99, f'{inject}: previous copy lost')
        # not wedged: a normal update (or rollback) works afterwards
        if b == 99:
            r = thermo('update', 'apply', '--yes', '--no-detach', '--allow-quarantined', *sim)
            check(r.returncode == 0 and build_of(p / 'Thermo.app') == 100, f'{inject}: later update: {r.stdout}{r.stderr}')
        r = thermo('update', 'rollback', '--yes', '--no-detach', *sim[:3])
        check(r.returncode == 0 and consistent(p, inject + ' rollback') == 99, f'{inject}: later rollback: {r.stdout}{r.stderr}')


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
    p, sim = fresh(FEED_SAME)
    first = subprocess.Popen([THERMO, 'update', 'apply', '--yes', '--test-health-delay', '8', *map(str, sim)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    wait_for(p / '.thermo-updates/update.log', 'holding the health check')
    r2 = thermo('update', 'apply', '--yes', '--no-wait', *sim)
    check(r2.returncode == 5, f'competitor: {r2.returncode} {r2.stdout}{r2.stderr}')
    out = first.communicate(timeout=300)[0]
    check(first.returncode == 0 and consistent(p, 'detached', same=True) == 100, f'first: {first.returncode} {out}')
    time.sleep(2)
    jobs = [l for l in run(['launchctl', 'list']).stdout.splitlines() if 'cz.sgdovin.Thermo.updater-sim.' in l]
    check(not jobs, f'coordinator jobs left: {jobs}')


@case('detached coordinator crash: launchd restarts it and it recovers')
def _():
    p, sim = fresh(FEED_SAME)
    r = thermo('update', 'apply', '--yes', '--test-inject', 'crash-after:swap', *sim, timeout=300)
    check(r.returncode == 0 and 'recovered' in r.stdout, r.stdout + r.stderr)
    consistent(p, 'launchd restart', same=True)
    time.sleep(2)
    check(not [l for l in run(['launchctl', 'list']).stdout.splitlines() if 'cz.sgdovin.Thermo.updater-sim.' in l], 'job left behind')


def sim_dir(name):
    d = WORK / name
    d.mkdir()
    (d / '.thermo-simulation-root').touch()
    return d


def install_local(d, app, test_args='', sudoers='0'):
    env = dict(os.environ, THERMO_INSTALL_SIMULATE=str(d), THERMO_INSTALL_SUDOERS=sudoers, THERMO_INSTALL_CLI='0', THERMO_INSTALL_TEST_ARGS=test_args)
    return run(['zsh', ROOT / 'Tools/install-local.sh', app], env=env)


def local_status(d):
    return run([THERMO, 'update', 'status', '--simulate', '--prefix', d, '--json'])


def snapshot_state(d):
    def h(f):
        return sha(f) if f.exists() else None
    return {'app': UpdateTransaction_inode(d / 'Thermo.app'), 'build': build_of(d / 'Thermo.app'), 'helpers': helpers(d), 'daemons': daemons(d),
            'update-root': h(d / 'root/thermo-update-root'), 'keys': h(d / 'root/update-keys.txt'), 'collector': h(d / 'root/install-collector.sh'),
            'sudoers': h(d / 'sudoers.d/thermo-update'),
            'floor': int((d / 'root/update/floor').read_text()) if (d / 'root/update/floor').exists() else 0}


def UpdateTransaction_inode(path):
    try:
        return os.lstat(path).st_ino
    except FileNotFoundError:
        return None


def journal_pending(d):
    st = state(d)
    return st is not None and st['phase'] != 'done'


@case('local install (simulated): fresh install, manual upgrade and downgrade raise but never lower the floor')
def _():
    d = sim_dir('local-floor')
    r = install_local(d, OLD, sudoers='1')
    check(r.returncode == 0, r.stdout + r.stderr)
    st = snapshot_state(d)
    check(st['build'] == 99 and st['helpers'] == OLD_HELPERS and st['daemons'] == 'running' and st['floor'] == 99, f'fresh: {st}')
    rule = (d / 'sudoers.d/thermo-update').read_text()
    check(rule.strip().endswith('NOPASSWD: /Library/PrivilegedHelperTools/cz.sgdovin.Thermo/thermo-update-root') and oct((d / 'sudoers.d/thermo-update').stat().st_mode & 0o777) == '0o440', rule)
    m = json.loads(base64.b64decode(json.loads((FEED / 'stable.json').read_text())['manifest']))
    m.update(build=98, version='0.6.9')
    (WORK / 'm98b.json').write_text(json.dumps(m))
    env98 = WORK / 'env98b.json'
    env98.write_text(run(['swift', ROOT / 'Tools/release-key.swift', 'seal', WORK / 'm98b.json', '--key-file', KEY]).stdout)
    r = root_call(d, 'install-helpers', '--envelope', env98, '--trace', NEW / 'Contents/Helpers/thermo-trace', '--agent', NEW / 'Contents/Helpers/thermo-agent',
                  '--trace-sha', NEW_HELPERS[0], '--agent-sha', NEW_HELPERS[1], '--uid', str(os.getuid()))
    check(r.returncode == 3 and 'older than helper build 99' in r.stderr and helpers(d) == OLD_HELPERS, f'build 98 after bootstrap 99: {r.returncode} {r.stderr}')
    r = install_local(d, NEW)
    st = snapshot_state(d)
    check(r.returncode == 0 and st['build'] == 100 and st['helpers'] == NEW_HELPERS and st['floor'] == 100, f'manual upgrade: {st} {r.stderr}')
    check(build_of(d / '.thermo-backup/Thermo-previous.app') == 99, 'previous copy')
    r = install_local(d, OLD)
    st = snapshot_state(d)
    check(r.returncode == 0 and st['build'] == 99 and st['helpers'] == OLD_HELPERS and st['floor'] == 100, f'manual downgrade must keep floor 100: {st} {r.stderr}')
    r = install_local(d, OLD)  # reinstall of the same build (inode-based swap detection)
    check(r.returncode == 0 and snapshot_state(d)['build'] == 99, 'same-build reinstall')


def failure_cases():
    yield from (('bootstrap ' + f, f'--test-bootstrap-fail {f}') for f in ('validate', 'after-helpers', 'kill-after-helpers', 'root-files', 'sudoers'))
    yield from (('root crash ' + c, f'--test-root-crash {c}') for c in ROOT_CRASH_POINTS)
    yield ('sudo unavailable', '--test-no-sudo')
    yield ('health failure', '--test-fail-health')
    yield ('rename fails (atomic)', '--test-inject fail:swap')
    yield ('rename fails (two-step)', '--test-inject fail:swap --test-no-atomic-swap')
    for c in CRASH_POINTS:
        extra = (' --test-fail-health' if c.startswith('undo') else '') + (' --test-no-atomic-swap' if c.endswith(('-1', '-2')) else '')
        yield ('killed after ' + c, f'--test-inject crash-after:{c}{extra}')


@case('local install (simulated): failure, crash or kill at every boundary leaves the previous app and helpers (after recovery)')
def _():
    for i, (label, args) in enumerate(failure_cases()):
        d = sim_dir(f'local-fail-{i}')
        # base: build 99 installed twice (a same-build reinstall), so a previous copy exists too
        check(install_local(d, OLD).returncode == 0 and install_local(d, OLD).returncode == 0, f'{label}: base install')
        before = snapshot_state(d)
        r = install_local(d, NEW, test_args=args, sudoers='1')
        check((d / 'Thermo.app').is_dir() or r.returncode == 70, f'{label}: no app at the destination: {r.returncode}')
        expected = {'health failure': (13,)}.get(label, (70,) if label.startswith('killed') else (0, 1) if label == 'root crash prune' else (1,))
        check(r.returncode in expected, f'{label}: exit {r.returncode}, expected {expected}: {r.stdout[-500:]}{r.stderr[-300:]}')
        recovered_by = 'none'
        if journal_pending(d) or r.returncode == 70:
            s1 = local_status(d)  # recovery (the same path as app start and the next install-local)
            recovered_by = f'status exit {s1.returncode}'
        after = snapshot_state(d)
        floor_after = after.pop('floor')
        b0 = dict(before)
        b0.pop('floor')
        if r.returncode == 0:  # the failure point was not on this path (or harmless): installed
            check(after['build'] == 100 and after['helpers'] == NEW_HELPERS, f'{label}: exit 0 but {after}')
        elif after['build'] == 100 and after['helpers'] == NEW_HELPERS and recovered_by != 'none':
            pass  # recovery finished a commit that had already passed its health check
        else:
            for k in ('app', 'build', 'helpers', 'daemons'):
                check(after[k] == b0[k], f'{label}: {k} changed ({recovered_by})\n before {b0}\n after  {after}\n{r.stdout[-600:]}{r.stderr[-600:]}')
        check(after['daemons'] == 'running', f'{label}: collectors stopped')
        if after['build'] == 99:
            # whatever failed: root installer, keys, collector script and sudoers are the previous ones
            for k in ('update-root', 'keys', 'collector', 'sudoers'):
                check(after[k] == b0[k], f'{label}: {k} not restored ({recovered_by})')
        check(not journal_pending(d), f'{label}: journal still pending after recovery')
        check(floor_after >= 99, f'{label}: floor lowered')
        check(r.returncode != 0 or 'Result: installed' in r.stdout, f'{label}: success claimed without "installed"')
        # a clean retry works
        r2 = install_local(d, NEW, sudoers='1')
        check(r2.returncode == 0 and snapshot_state(d)['helpers'] == NEW_HELPERS and snapshot_state(d)['build'] == 100, f'{label}: retry {r2.stdout[-400:]}{r2.stderr[-400:]}')


NEW2 = forge(WORK / 'apps/new2/Thermo.app', '0.7.1', 100, NEW_REV, [OTHER_PUB], root_tag='k2')  # other keys + root tools, same helpers
_m = base64.b64decode(json.loads((FEED / 'stable.json').read_text())['manifest'])
(WORK / 'm-feed.json').write_bytes(_m)
ENV_K2 = WORK / 'env-k2.json'
ENV_K2.write_text(run(['swift', ROOT / 'Tools/release-key.swift', 'seal', WORK / 'm-feed.json', '--key-file', OTHER]).stdout)


def next_update_verifies(d, key_env, label):
    """A signed helper update (build 100, new helpers) through the root installer: exit 0 = verified."""
    r = root_call(d, 'install-helpers', '--envelope', key_env, '--trace', NEW / 'Contents/Helpers/thermo-trace', '--agent', NEW / 'Contents/Helpers/thermo-agent',
                  '--trace-sha', NEW_HELPERS[0], '--agent-sha', NEW_HELPERS[1], '--uid', str(os.getuid()))
    return r


@case('local install (simulated): SIGKILL after each root-file rename / the sudoers write restores the whole previous root state; the next update verifies with the installed app\'s keys')
def _():
    cases = [(f'--test-bootstrap-fail {k}', 1) for k in ('kill-after-root-file-1', 'kill-after-root-file-2', 'kill-after-root-file-3', 'kill-after-sudoers')]
    cases += [('--test-fail-health', 13), ('--test-inject crash-after:helpers', 70), ('--test-inject crash-after:start-agent', 70)]
    for args, code in cases:
        d = sim_dir('k2-' + args.split()[-1].replace(':', '-'))
        check(install_local(d, OLD).returncode == 0, f'{args}: base')
        before = snapshot_state(d)
        r = install_local(d, NEW2, test_args=args, sudoers='1')
        check(r.returncode == code, f'{args}: exit {r.returncode} (expected {code}): {r.stdout[-500:]}{r.stderr[-400:]}')
        if journal_pending(d) or r.returncode == 70:
            s1 = local_status(d)
            check(s1.returncode == 0, f'{args}: recovery {s1.returncode} {s1.stdout[-300:]}')
        after = snapshot_state(d)
        for k in ('app', 'build', 'helpers', 'daemons', 'update-root', 'keys', 'collector', 'sudoers'):
            check(after[k] == before[k], f'{args}: {k} not restored\n before {before}\n after  {after}')
        check(not journal_pending(d), f'{args}: pending')
        # The installed app (99) trusts K1: a K2-signed update is refused, a K1-signed one verifies.
        r = next_update_verifies(d, ENV_K2, args)
        check(r.returncode == 3 and 'signature' in r.stderr, f'{args}: K2 accepted after rollback: {r.returncode} {r.stderr}')
        r = next_update_verifies(d, FEED / 'stable.json', args)
        check(r.returncode == 0 and helpers(d) == NEW_HELPERS, f'{args}: K1-signed update rejected after rollback: {r.returncode} {r.stderr}')
    # Success: root now trusts exactly what the installed app (K2) trusts.
    d = sim_dir('k2-success')
    check(install_local(d, OLD).returncode == 0, 'base')
    r = install_local(d, NEW2, sudoers='1')
    check(r.returncode == 0, r.stdout + r.stderr)
    check(next_update_verifies(d, FEED / 'stable.json', 'ok').returncode == 3, 'K1 still trusted after installing a K2 app')
    check(next_update_verifies(d, ENV_K2, 'ok').returncode == 0, 'K2-signed update rejected after installing a K2 app')


@case('local install (simulated): killed mid-install, the NEXT install-local recovers first and then installs')
def _():
    d = sim_dir('local-next')
    check(install_local(d, OLD).returncode == 0, 'base')
    r = install_local(d, NEW, test_args='--test-inject crash-after:swap')
    check(r.returncode == 70 and journal_pending(d) and (d / 'Thermo.app').is_dir(), f'{r.returncode}')
    r = install_local(d, NEW)
    check(r.returncode == 0 and 'Recovering an interrupted install' in r.stdout and snapshot_state(d)['build'] == 100 and helpers(d) == NEW_HELPERS, r.stdout + r.stderr)


@case('local install (simulated): first install interrupted at every step ends installed or with no app (never half)')
def _():
    for c in CRASH_POINTS:
        d = sim_dir(f'local-fresh-{c}')
        extra = ' --test-fail-health' if c.startswith('undo') else ''
        r = install_local(d, OLD, test_args=f'--test-inject crash-after:{c}{extra}')
        if journal_pending(d) or r.returncode == 70:
            local_status(d)
        check(not journal_pending(d), f'{c}: pending')
        b = build_of(d / 'Thermo.app')
        check(b in (None, 99), f'{c}: {b}')
        if b == 99:
            check(helpers(d) == OLD_HELPERS and daemons(d) == 'running', f'{c}: installed without its helpers')
        else:
            check(not (d / 'root/thermo-update-root').exists() and not (d / 'root/update-keys.txt').exists(), f'{c}: aborted first install left root tools/keys')
        r = install_local(d, OLD)
        check(r.returncode == 0 and build_of(d / 'Thermo.app') == 99, f'{c}: retry {r.stderr[-300:]}')


@case('local install (simulated): missing prerequisites change nothing')
def _():
    d = sim_dir('local-prereq')
    check(install_local(d, OLD).returncode == 0, 'base')
    before = snapshot_state(d)
    broken = WORK / 'apps/broken/Thermo.app'
    shutil.rmtree(broken.parent, ignore_errors=True)
    broken.parent.mkdir(parents=True)
    run(['ditto', NEW, broken])
    (broken / 'Contents/Resources/install-bootstrap.sh').unlink()
    r = install_local(d, broken)
    check(r.returncode != 0 and snapshot_state(d) == before, f'missing bootstrap script: {r.stderr}')


@case('collectors stopped with unchanged helpers: the update restarts them (rule) or refuses as degraded (exit 17)')
def _():
    for sudo in ('rule', 'none'):
        p, sim = fresh()
        prep_root(p, sim)  # simulated root with the old helpers
        same = ['--simulate', '--prefix', p, '--feed', f'file://{FEED_SAME}', '--trust-key', PUBFILE]
        (p / 'root/daemons').write_text('stopped\n')
        extra = ['--test-no-sudo'] if sudo == 'none' else []
        r = thermo('update', 'apply', '--yes', '--no-detach', *extra, *same)
        if sudo == 'rule':
            check(r.returncode == 0 and 'Collectors restarted' in r.stdout, r.stdout + r.stderr)
            check(build_of(p / 'Thermo.app') == 100 and daemons(p) == 'running' and helpers(p) == OLD_HELPERS, 'state after reconcile')
        else:
            check(r.returncode == 17 and 'degraded' in r.stdout, f'{r.returncode} {r.stdout}{r.stderr}')
            check(build_of(p / 'Thermo.app') == 99 and daemons(p) == 'stopped' and state(p) is None, 'changed something')
            st = thermo('update', 'status', *same[:3], '--json')
            check(st.returncode == 17 and json.loads(st.stdout)['collectors'].startswith('degraded'), f'status: {st.returncode} {st.stdout}')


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
if not failed and not os.environ.get('THERMO_SIM_KEEP'):
    shutil.rmtree(WORK, ignore_errors=True)
sys.exit(1 if failed else 0)
