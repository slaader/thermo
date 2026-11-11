# Windows update simulation (Docs/UPDATES.md, "Windows: testing without touching the installation").
#
#   powershell -ExecutionPolicy Bypass -File Tools\test-update-sim-windows.ps1 [-Work <dir>] [-Filter <substring>] [-Release]
#
# Builds thermo.exe, thermo-service.exe and the driver (ports/crates/thermo-service/examples/update-sim.rs),
# then runs every case against marked simulation roots under -Work (default ports\target\update-sim).
# It never touches %ProgramFiles%\Thermo, the ThermoCollector service, Windows Installer, sudo-like
# elevation prompts or the network: each case runs its own simulated service on its own pipe, a
# file:// feed and throwaway Ed25519 keys, and only stops processes it started.
# -Work must not be inside %ProgramFiles%, %ProgramData%, %SystemRoot%, %APPDATA% or %LOCALAPPDATA%
# (the simulation refuses such prefixes); the default under the checkout is fine.
param(
    [string]$Work = "",
    [string]$Filter = "",
    [switch]$Release
)
$ErrorActionPreference = "Stop"
$Ports = Join-Path (Split-Path -Parent $PSScriptRoot) "ports"
Set-Location $Ports
$Profile = if ($Release) { "release" } else { "debug" }
$Flags = @()
if ($Release) { $Flags += "--release" }
& cargo build @Flags -p thermo-cli --bin thermo -p thermo-service --bin thermo-service --example update-sim
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
if ($Work -eq "") { $Work = Join-Path $Ports "target\update-sim" }
$Bin = Join-Path $Ports "target\$Profile"
$Args = @("--bin", $Bin, "--work", $Work)
if ($Filter -ne "") { $Args += @("-k", $Filter) }
& (Join-Path $Bin "examples\update-sim.exe") @Args
exit $LASTEXITCODE
