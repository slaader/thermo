#!/usr/bin/env python3
from pathlib import Path
import subprocess
root=Path(__file__).resolve().parents[1]
destination=root/'.build/native-tests'
destination.parent.mkdir(exist_ok=True)
subprocess.run(['xcrun','clang','-O2','-fblocks','-Wall','-Wextra','-I',str(root/'Sources/CThermo/include'),str(root/'Tests/native_tests.c'),str(root/'Sources/CThermo/metrics.c'),'-lktrace','-o',str(destination)],check=True)
subprocess.run([str(destination)],check=True)
