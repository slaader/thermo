#!/usr/bin/env python3
"""Exercise the real collector with temporary files and stubbed helper connections."""
from pathlib import Path
import subprocess

root = Path(__file__).resolve().parents[1]
scratch = root / '.build-data'
subprocess.run(['swift', 'build', '-c', 'release', '--scratch-path', str(scratch)], cwd=root, check=True)
products = scratch / 'release'
# Xcode's Swift build engine and classic SwiftPM place the C module map differently.
maps = sorted(scratch.rglob('CThermo.modulemap')) + sorted(scratch.rglob('CThermo.build/module.modulemap'))
if not maps:
    raise SystemExit('CThermo module map not found in .build-data')
sources = [root / 'Sources/ThermoApp' / (name + '.swift') for name in [
    'Models', 'Rolling', 'Wire', 'Topology', 'History', 'Telemetry', 'MonitoringData', 'SharedMapping', 'ProcessFocus', 'ChartRestore'
]]
target = scratch / 'telemetry-smoke'
subprocess.run(['xcrun', '--sdk', 'macosx', 'swiftc', '-O', '-swift-version', '5', '-I', str(products),
                '-Xcc', '-fmodule-map-file=' + str(maps[0]), '-L', str(products),
                '-lThermoCore', '-lCThermo', *map(str, sources), str(root / 'Tests/telemetry_smoke.swift'),
                '-framework', 'IOKit', '-framework', 'CoreFoundation', '-o', str(target)], cwd=root, check=True)
subprocess.run([str(target)], cwd=root, check=True)
