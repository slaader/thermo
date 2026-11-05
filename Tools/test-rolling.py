from pathlib import Path
import subprocess
r=Path(__file__).resolve().parents[1]
subprocess.run(['xcrun','swiftc','-O',str(r/'Sources/ThermoApp/Models.swift'),str(r/'Sources/ThermoApp/Rolling.swift'),str(r/'Tests/rolling_tests.swift'),'-o',str(r/'.build/rolling-tests')],check=True)
subprocess.run([str(r/'.build/rolling-tests')],check=True)
