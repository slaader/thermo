#!/usr/bin/env python3
from pathlib import Path
import subprocess
r=Path(__file__).resolve().parents[1];target=r/'.build/wire-tests'
subprocess.run(['xcrun','swiftc','-O',str(r/'Sources/ThermoApp/Models.swift'),str(r/'Sources/ThermoApp/Wire.swift'),str(r/'Tests/wire_tests.swift'),'-o',str(target)],check=True)
subprocess.run([str(target)],check=True)
