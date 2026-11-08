#!/usr/bin/env python3
from pathlib import Path
import subprocess
root=Path(__file__).resolve().parents[1]
destination=root/'.build/native-tests'
destination.parent.mkdir(exist_ok=True)
subprocess.run(['xcrun','clang','-O2','-fblocks','-Wall','-Wextra','-I',str(root/'Sources/CThermo/include'),str(root/'Tests/native_tests.c'),str(root/'Sources/CThermo/metrics.c'),'-lktrace','-o',str(destination)],check=True)
subprocess.run([str(destination)],check=True)
memory_destination=root/'.build/process-memory-tests'
subprocess.run(['xcrun','clang','-O2','-Wall','-Wextra','-I',str(root/'Sources/CThermo/include'),str(root/'Tests/process_memory_tests.c'),'-o',str(memory_destination)],check=True)
subprocess.run([str(memory_destination)],check=True)
# The memory formula is tested in native_tests.c; make sure the sensor reader still uses it
# and does not fall back to the queue counters (active/inactive mix in file cache).
sensors=(root/'Sources/CThermo/sensors.c').read_text()
assert 'thermo_memory_used_pages(&vm)' in sensors and 'active_count' not in sensors, 'sensors.c must compute memory_used with thermo_memory_used_pages()'
print('PASS: sensors.c uses thermo_memory_used_pages')
