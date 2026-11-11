<#
.SYNOPSIS
  Builds Thermo_<version>_x64.msi: the Tauri app, the ThermoCollector service, the thermo CLI,
  the update keys and the notices, in one per-machine MSI (Docs/WINDOWS-INSTALL.md).

.DESCRIPTION
  Version and build come from Config/Version.txt and Config/BuildNumber.txt (shared numbering with
  the Mac). MSI ProductVersion = major.minor.build (Windows Installer ignores a fourth field and
  compares only three; Thermo orders releases by build).

  Steps: cargo build --release (service + CLI) -> stage the payload in ports\target\installer\payload
  -> check that the staged binaries report the same version/build -> tauri build with the custom WiX
  template and fragment (ports\installer\wix) -> ICE validation with smoke.exe -> copy to
  ports\target\installer\Thermo_<version>_x64.msi, write <msi>.receipt.json and print the SHA-256.

  Source provenance, as the Mac build receipt (Tools/build-app.sh, Tools/build-receipt.py): in a git
  checkout the revision is HEAD and dirty = `git status --porcelain` is not empty. A copied tree (the
  PC has no checkout) needs <repo>\.thermo-source.json = {"revision": "<40 hex>", "dirty": false}, as
  written by `git archive HEAD` copies (Docs/WINDOWS-INSTALL.md, "Build"). A dirty or unknown source
  is refused unless -Dev; the receipt then says dirty = true, which publish-windows-release.sh refuses.

  Receipt (<msi>.receipt.json, read by Tools/publish-windows-release.sh):
    {"schema": 1, "revision", "dirty", "version", "build", "sha256", "msiVersion", "builtAt"}

  Run from any directory on the Windows build machine (Rust MSVC, Node, VS Build Tools):
    powershell -NoProfile -ExecutionPolicy Bypass -File ports\installer\build-msi.ps1
#>
[CmdletBinding()]
param(
    # Skip `npm ci` when node_modules is already installed.
    [switch]$SkipNpmInstall,
    # Skip the ICE validation pass (light already runs the ICEs; this lists them in one place).
    [switch]$SkipIce,
    # Development build: a dirty or unknown source tree is allowed (the receipt records dirty = true).
    [switch]$Dev,
    # Development only: build number instead of Config/BuildNumber.txt (local test MSIs such as
    # 116/117 that are never published). Implies a dirty receipt.
    [int]$Build = 0
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

function Invoke-Checked([string]$what, [scriptblock]$block) {
    & $block
    if ($LASTEXITCODE -ne 0) { throw "$what failed with exit code $LASTEXITCODE" }
}

# The C runtime is linked statically (ports/.cargo/config.toml, +crt-static), so the MSI ships no
# Visual C++ redistributable. A RUSTFLAGS variable would replace those flags: refuse to build with one.
if ($env:RUSTFLAGS -or $env:CARGO_ENCODED_RUSTFLAGS) {
    throw 'RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS is set; it would drop +crt-static from ports/.cargo/config.toml. Unset it.'
}

# Fails when a shipped binary imports the dynamic C/C++ runtime (normal or delay-load imports).
function Assert-StaticCrt([string[]]$paths) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $dumpbin = $null
    if (Test-Path $vswhere) {
        $dumpbin = & $vswhere -latest -products * -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' | Select-Object -First 1
    }
    if (-not $dumpbin -or -not (Test-Path $dumpbin)) { throw 'dumpbin.exe not found (VS Build Tools C++ workload); cannot check the CRT imports' }
    foreach ($p in $paths) {
        $deps = & $dumpbin /nologo /dependents $p | ForEach-Object { $_.Trim() } | Where-Object { $_ -match '\.dll$' }
        if ($LASTEXITCODE -ne 0) { throw "dumpbin /dependents $p failed" }
        $crt = @($deps | Where-Object { $_ -match '^(vcruntime|msvcp|ucrtbase|concrt|vccorlib|api-ms-win-crt-)' })
        if ($crt.Count -gt 0) { throw "$p imports the dynamic C runtime: $($crt -join ', ') (static CRT expected, see ports/.cargo/config.toml)" }
        Write-Host ("static CRT ok: {0} imports {1}" -f (Split-Path -Leaf $p), (($deps | Sort-Object -Unique) -join ' '))
    }
}

$ports = Split-Path -Parent $PSScriptRoot
$repo = Split-Path -Parent $ports
$version = (Get-Content -Raw (Join-Path $repo 'Config\Version.txt')).Trim()
$buildText = (Get-Content -Raw (Join-Path $repo 'Config\BuildNumber.txt')).Trim()
if ($Build -ne 0) {
    if (-not $Dev) { throw '-Build overrides Config/BuildNumber.txt: development builds only (add -Dev)' }
    $buildText = "$Build"
}

if ($version -notmatch '^(\d+)\.(\d+)\.(\d+)$') { throw "Config/Version.txt is not final semver x.y.z: '$version'" }
$major = [int]$Matches[1]; $minor = [int]$Matches[2]
if ($buildText -notmatch '^\d+$') { throw "Config/BuildNumber.txt is not an integer: '$buildText'" }
$build = [int]$buildText
if ($major -gt 255 -or $minor -gt 255) { throw "MSI allows major and minor up to 255 ($version)" }
if ($build -lt 1 -or $build -gt 65535) { throw "MSI allows a build field of 1..65535 ($build)" }
$msiVersion = "$major.$minor.$build"
Write-Host "Thermo $version (build $build) -> MSI ProductVersion $msiVersion"

# Source revision and cleanliness (see the header).
$revision = $null; $dirty = $true
if ((Test-Path (Join-Path $repo '.git')) -and (Get-Command git -ErrorAction SilentlyContinue)) {
    $revision = (git -C $repo rev-parse HEAD).Trim()
    $dirty = [bool](git -C $repo status --porcelain)
} elseif (Test-Path (Join-Path $repo '.thermo-source.json')) {
    $stamp = Get-Content -Raw (Join-Path $repo '.thermo-source.json') | ConvertFrom-Json
    $revision = "$($stamp.revision)"; $dirty = [bool]$stamp.dirty
}
if ($revision -notmatch '^[0-9a-f]{40}$') { $revision = $null; $dirty = $true }
if ($Build -ne 0) { $dirty = $true } # not reproducible from the revision's Config
if ($dirty -and -not $Dev) {
    throw "source tree is dirty or unknown (revision: $revision); commit and copy a clean tree, or use -Dev for a local build"
}
Write-Host ("source {0}{1}" -f $(if ($revision) { $revision } else { '(unknown)' }), $(if ($dirty) { ' (dirty: development build)' } else { '' }))

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $ports 'target' }
$release = Join-Path $target 'release'
$out = Join-Path $target 'installer'
$payload = Join-Path $out 'payload'

# 1. Service and CLI, in their own target directory: tauri build renames the app to Thermo.exe in
#    target\release, which on a case-insensitive file system is the same file as the CLI's thermo.exe.
$cliTarget = Join-Path $out 'cargo'
# The version/build the Rust crates embed (thermo-version reads THERMO_CONFIG_DIR): with -Build a
# private copy of Config with that build number, so the source tree itself stays unmodified.
if ($Build -ne 0) {
    $cfg = Join-Path $out 'config-override'
    New-Item -ItemType Directory -Force -Path $cfg | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $cfg 'Version.txt'), "$version`n")
    [System.IO.File]::WriteAllText((Join-Path $cfg 'BuildNumber.txt'), "$build`n")
    $env:THERMO_CONFIG_DIR = $cfg
} else {
    Remove-Item Env:THERMO_CONFIG_DIR -ErrorAction SilentlyContinue
}
Push-Location $ports
try {
    Invoke-Checked 'cargo build' { cargo build --release --locked -p thermo-service -p thermo-cli --target-dir $cliTarget }
} finally { Pop-Location }
$cliRelease = Join-Path $cliTarget 'release'

# 2. Payload.
if (Test-Path $payload) { Remove-Item -Recurse -Force $payload }
New-Item -ItemType Directory -Force -Path (Join-Path $payload 'bin'), (Join-Path $payload 'keys'), (Join-Path $payload 'pawnio') | Out-Null
Copy-Item (Join-Path $cliRelease 'thermo-service.exe') $payload
Copy-Item (Join-Path $cliRelease 'thermo.exe') (Join-Path $payload 'bin')
Copy-Item (Join-Path $repo 'Config\UpdatePublicKeys.txt') (Join-Path $payload 'keys')
Copy-Item (Join-Path $PSScriptRoot 'LICENSE.txt') $payload
# PawnIO modules (pinned and signed; thermo-sys checks the same SHA-256 before loading them).
foreach ($f in 'AMDFamily17.bin', 'IntelMSR.bin', 'COPYING', 'README.md') {
    Copy-Item (Join-Path $ports "third_party\pawnio-modules\$f") (Join-Path $payload 'pawnio')
}
# PawnIO setup for the optional feature: the official unmodified release, pinned in
# thermo-service/src/install.rs (the hook checks the same hash and Authenticode before running it).
$installRs = Get-Content -Raw (Join-Path $ports 'crates\thermo-service\src\install.rs')
$pin = { param($name) if ($installRs -match ('pub const ' + $name + ': &str =\s*"([^"]+)"')) { $Matches[1] } else { throw "$name not found in install.rs" } }
$pawnSha = & $pin 'PAWNIO_SETUP_SHA256'
$pawnUrl = & $pin 'PAWNIO_SETUP_URL'
$pawnVer = & $pin 'PAWNIO_SETUP_VERSION'
$cache = Join-Path $out "download\PawnIO_setup-$pawnVer.exe"
if (-not (Test-Path $cache) -or (Get-FileHash -Algorithm SHA256 $cache).Hash -ne $pawnSha) {
    New-Item -ItemType Directory -Force -Path (Split-Path $cache) | Out-Null
    Write-Host "downloading $pawnUrl"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -UseBasicParsing -Uri $pawnUrl -OutFile "$cache.part"
    Move-Item -Force "$cache.part" $cache
}
$got = (Get-FileHash -Algorithm SHA256 $cache).Hash.ToLowerInvariant()
if ($got -ne $pawnSha) { Remove-Item -Force $cache; throw "PawnIO_setup.exe SHA-256 $got, pinned $pawnSha" }
$sig = Get-AuthenticodeSignature $cache
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch 'CN=namazso\.eu') {
    throw "PawnIO_setup.exe signature: $($sig.Status) $($sig.SignerCertificate.Subject)"
}
Copy-Item $cache (Join-Path $payload 'pawnio\PawnIO_setup.exe')
Write-Host "PawnIO setup $pawnVer verified (SHA-256 $got, signer $($sig.SignerCertificate.Subject))"
$keys = @(Get-Content (Join-Path $payload 'keys\UpdatePublicKeys.txt') | Where-Object { $_ -match '^[A-Za-z0-9+/]{43}=$' })
if ($keys.Count -lt 1) { throw 'Config/UpdatePublicKeys.txt holds no Ed25519 public key' }

# 3. Third-party notices: every crate linked into the three shipped binaries (normal dependencies,
#    no proc macros, Windows target) with its licence expression and its licence files.
$notices = New-Object System.Text.StringBuilder
[void]$notices.AppendLine("Thermo $version (build $build) - third-party components")
[void]$notices.AppendLine('')
[void]$notices.AppendLine('Rust crates (name version - licence - repository):')
Push-Location $ports
try {
    $lines = cargo tree --locked -p thermo-app -p thermo-service -p thermo-cli -e 'normal,no-proc-macro' `
        --target x86_64-pc-windows-msvc --prefix none -f '{p}|{l}|{r}'
    if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }
} finally { Pop-Location }
$crates = @{}
foreach ($l in $lines) {
    $l = ($l -replace ' \(\*\)$', '')
    if ($l -notmatch '^(\S+) v(\S+)( \(([^)]*)\))?\|([^|]*)\|(.*)$') { continue }
    $name = $Matches[1]; $ver = $Matches[2]; $local = $Matches[4]
    if ($local -and (Test-Path $local)) { continue } # workspace crates (Thermo itself)
    $crates["$name $ver"] = @{ name = $name; version = $ver; license = $Matches[5]; repo = $Matches[6].Trim() }
}
$registry = Join-Path $(if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }) 'registry\src'
$texts = [ordered]@{}
foreach ($k in ($crates.Keys | Sort-Object)) {
    $c = $crates[$k]
    [void]$notices.AppendLine(("  {0} {1} - {2} - {3}" -f $c.name, $c.version, $c.license, $c.repo))
    $dir = Get-ChildItem -Directory -Path $registry -ErrorAction SilentlyContinue |
        ForEach-Object { Join-Path $_.FullName ("{0}-{1}" -f $c.name, $c.version) } |
        Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $dir) { continue }
    Get-ChildItem -File -Path $dir | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)' } | ForEach-Object {
        $t = (Get-Content -Raw $_.FullName).Trim()
        if (-not $texts.Contains($t)) { $texts[$t] = New-Object System.Collections.ArrayList }
        [void]$texts[$t].Add("$($c.name) $($c.version) ($($_.Name))")
    }
}
[void]$notices.AppendLine('')
[void]$notices.AppendLine('JavaScript bundled into the app UI: @tauri-apps/api - Apache-2.0 OR MIT - https://github.com/tauri-apps/tauri')
[void]$notices.AppendLine('Installer runtime: WiX Toolset 3.14 custom actions (WixCA) - MS-RL - https://github.com/wixtoolset/wix3')
[void]$notices.AppendLine('PawnIO modules (pawnio\AMDFamily17.bin, IntelMSR.bin) - LGPL-2.1-or-later, see pawnio\COPYING - https://github.com/namazso/PawnIO.Modules')
[void]$notices.AppendLine("PawnIO setup $pawnVer (optional feature, pawnio\PawnIO_setup.exe) - redistributed unmodified, as its installer permits - https://github.com/namazso/PawnIO.Setup")
[void]$notices.AppendLine('')
[void]$notices.AppendLine('Licence texts (each followed by the components it was found in):')
foreach ($t in $texts.Keys) {
    [void]$notices.AppendLine('')
    [void]$notices.AppendLine(('=' * 78))
    [void]$notices.AppendLine(($texts[$t] -join ', '))
    [void]$notices.AppendLine(('=' * 78))
    [void]$notices.AppendLine($t)
}
[System.IO.File]::WriteAllText((Join-Path $payload 'THIRD-PARTY-NOTICES.txt'), $notices.ToString(), (New-Object System.Text.UTF8Encoding($true)))
Write-Host ("notices: {0} crates, {1} distinct licence texts" -f $crates.Count, $texts.Count)

# 4. The staged binaries must carry exactly this version/build (thermo-version reads the same files).
$v = & (Join-Path $payload 'bin\thermo.exe') version --json | ConvertFrom-Json
$sv = & (Join-Path $payload 'thermo-service.exe') msi-hook 2>&1 | Out-String
if ($v.version -ne $version -or [int]$v.build -ne $build) {
    throw "thermo.exe reports $($v.version) build $($v.build), Config says $version build $build (stale build?)"
}
if ($sv -notmatch [regex]::Escape("Thermo $version (build $build)") -and $sv -notmatch 'msi-hook: expected') {
    throw "thermo-service.exe does not look like this build: $sv"
}

# 5. App + MSI through Tauri's bundler (custom template + fragment, see tauri.conf.json).
$override = @{ version = $version; bundle = @{ windows = @{ wix = @{ version = $msiVersion } } } } | ConvertTo-Json -Depth 6 -Compress
$overridePath = Join-Path $out 'tauri.version.json'
[System.IO.File]::WriteAllText($overridePath, $override, (New-Object System.Text.UTF8Encoding($false)))
$env:TAURI_THERMO_PAYLOAD = $payload
$env:TAURI_THERMO_VERSION = $version
$env:TAURI_THERMO_BUILD = "$build"
Push-Location (Join-Path $ports 'app')
try {
    if (-not $SkipNpmInstall) { Invoke-Checked 'npm ci' { npm ci --no-audit --no-fund } }
    Invoke-Checked 'tauri build' { npx tauri build --config $overridePath }
} finally {
    Pop-Location
    Remove-Item Env:TAURI_THERMO_PAYLOAD, Env:TAURI_THERMO_VERSION, Env:TAURI_THERMO_BUILD -ErrorAction SilentlyContinue
}

# The three shipped executables must not need the Visual C++ runtime (no redistributable in the MSI).
Assert-StaticCrt @((Join-Path $payload 'thermo-service.exe'), (Join-Path $payload 'bin\thermo.exe'), (Join-Path $release 'Thermo.exe'))

$built = Join-Path $release "bundle\msi\Thermo_${version}_x64_cs-CZ.msi"
if (-not (Test-Path $built)) { throw "tauri build did not produce $built" }
$msi = Join-Path $out "Thermo_${version}_x64.msi"
Copy-Item -Force $built $msi

# 6. ICE validation (warnings are reviewed in Reports/ports/phase3a-installer.md).
if (-not $SkipIce) {
    $smoke = Join-Path $(if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { '.' }) 'tauri\WixTools314\smoke.exe'
    if (Test-Path $smoke) {
        $ErrorActionPreference = 'Continue' # smoke reports on stderr; that is data here
        $ice = & $smoke -nologo $msi 2>&1 | ForEach-Object { "$_" } | Out-String
        $iceExit = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
        $icePath = Join-Path $out 'ice.txt'
        [System.IO.File]::WriteAllText($icePath, $ice)
        Write-Host "ICE validation (exit $iceExit), full output in ${icePath}:"
        Write-Host $ice
        if ($iceExit -ne 0 -and $ice -match 'error ICE') { throw 'ICE validation reported errors' }
    } else {
        Write-Warning "smoke.exe not found ($smoke); ICE validation skipped"
    }
}

$hash = (Get-FileHash -Algorithm SHA256 $msi).Hash.ToLowerInvariant()
$receipt = [ordered]@{
    schema     = 1
    revision   = $(if ($revision) { $revision } else { '' })
    dirty      = $dirty
    version    = $version
    build      = $build
    msiVersion = $msiVersion
    sha256     = $hash
    builtAt    = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
}
[System.IO.File]::WriteAllText("$msi.receipt.json", ($receipt | ConvertTo-Json) + "`n", (New-Object System.Text.UTF8Encoding($false)))
Remove-Item Env:THERMO_CONFIG_DIR -ErrorAction SilentlyContinue
Write-Host "MSI: $msi"
Write-Host "receipt: $msi.receipt.json (revision $($receipt.revision), dirty $dirty)"
Write-Host "SHA-256: $hash"
Write-Host "Size: $((Get-Item $msi).Length) bytes"
