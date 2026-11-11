<#
.SYNOPSIS
  Native Task Scheduler integration check for the Windows updater's recovery tasks
  (Docs/UPDATES.md, "Windows: manual Task Scheduler check"; review phase 3 round 4).

.DESCRIPTION
  The update simulation models Task Scheduler (tasks are JSON records, "SYSTEM" is an environment
  marker). This script checks the native behaviour the updater relies on, with HARMLESS test tasks:
  every task lives in its own folder \ThermoTaskCheck\, runs only a probe that writes a JSON report
  into a scratch directory, and is deleted at the end. It never touches \Thermo\ tasks, the update
  store, the ThermoCollector service or an installed Thermo.

  It CREATES AND RUNS REAL SYSTEM TASKS. Run it only on a disposable or explicitly approved machine,
  from an elevated PowerShell, with -IUnderstandThisCreatesSystemTasks. It refuses to run where the
  ThermoCollector service exists unless -AllowInstalledThermo is given as well.

  Checks (numbers = the round-4 review's list):
   1. action parsing (an image path with spaces, the updater's argument shape), working-directory
      independence, SYSTEM identity (S-1-5-18) and SeTcbPrivilege, folder and task security
      descriptors (owner/DACL), and that an ordinary user cannot change the task (manual step: see
      the output).
   2. /Create and /Run acknowledgement versus the actual start (latency), a /Run whose action image
      is missing, the stored one-shot settings (start boundary in the past, battery/idle conditions,
      execution time limit, multiple-instances policy), and that an abandoned one-shot does not start
      again by itself within the observation window.
   3. two per-run tasks run concurrently; a second /Run of a running task (IgnoreNew expected).
   4. /Delete of a finished task, /Query and /Delete of a missing one (exit codes the updater uses),
      a task whose probe dies after "accepting" (finding 15's precondition: the scheduler reports it
      finished, nothing restarts it).

.PARAMETER Work
  Scratch directory (created; must not exist or be empty). Default: $env:TEMP\thermo-task-check-<time>.

.PARAMETER ObserveSeconds
  How long to watch an abandoned one-shot for an unexpected start (default 120).
#>
[CmdletBinding()]
param(
    [string]$Work = (Join-Path $env:TEMP ("thermo-task-check-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))),
    [int]$ObserveSeconds = 120,
    [switch]$IUnderstandThisCreatesSystemTasks,
    [switch]$AllowInstalledThermo
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

if (-not $IUnderstandThisCreatesSystemTasks) {
    throw 'This creates and runs real SYSTEM scheduled tasks. Re-run with -IUnderstandThisCreatesSystemTasks on an approved machine.'
}
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw 'Run from an elevated PowerShell.' }
if ((Get-Service -Name ThermoCollector -ErrorAction SilentlyContinue) -and -not $AllowInstalledThermo) {
    throw 'ThermoCollector is installed here. Use a disposable machine, or add -AllowInstalledThermo if this one is approved.'
}
if ((Test-Path $Work) -and (Get-ChildItem $Work -Force | Select-Object -First 1)) { throw "$Work is not empty" }

$Folder = 'ThermoTaskCheck'
$schtasks = Join-Path $env:SystemRoot 'System32\schtasks.exe'
$results = [System.Collections.Generic.List[object]]::new()
function Result([string]$Check, [bool]$Ok, [string]$Detail) {
    $results.Add([pscustomobject]@{ Check = $Check; Ok = $Ok; Detail = $Detail })
    $tag = if ($Ok) { 'ok  ' } else { 'FAIL' }
    Write-Host "$tag  $Check - $Detail"
}
function Schtasks([string[]]$ArgList) {
    $out = & $schtasks @ArgList 2>&1 | Out-String
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = $out.Trim() }
}

# The probe: a copy of PowerShell's host is not needed - a small .cmd in a directory with spaces that
# records identity, privileges, cwd and arguments, optionally sleeps, optionally "accepts" and dies.
$probeDir = Join-Path $Work 'probe dir with spaces'
$reports = Join-Path $Work 'reports'
New-Item -ItemType Directory -Force -Path $probeDir, $reports | Out-Null
$probe = Join-Path $probeDir 'probe task.cmd'
@'
@echo off
rem %1 = report name, %2 = seconds to sleep, %3 = "accept-and-die" or "-", rest = the updater-shaped arguments
set R=%~dp0..\reports\%~1
echo start %DATE% %TIME%>> "%R%.starts"
whoami /user /fo csv /nh > "%R%.user"
whoami /priv /fo csv /nh > "%R%.priv"
cd > "%R%.cwd"
echo %* > "%R%.args"
if "%~3"=="accept-and-die" (echo accepted> "%R%.accepted" & exit /b 70)
if not "%~2"=="0" ping -n %~2 127.0.0.1 > nul
echo done> "%R%.done"
'@ | Set-Content -Encoding ascii -Path $probe

function New-ProbeTask([string]$Name, [string]$Report, [int]$Sleep, [string]$Mode = '-') {
    $tr = "`"$probe`" $Report $Sleep $Mode --update-recover --update-run recover-00000000-0000-0000-0000-000000000000"
    Schtasks @('/Create', '/F', '/RU', 'SYSTEM', '/RL', 'HIGHEST', '/TN', "$Folder\$Name", '/TR', $tr, '/SC', 'ONCE', '/ST', '00:00')
}
function Wait-File([string]$Path, [int]$Seconds) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.Elapsed.TotalSeconds -lt $Seconds) { if (Test-Path $Path) { return $sw.Elapsed.TotalSeconds }; Start-Sleep -Milliseconds 200 }
    return $null
}

try {
    # --- 1. action, identity, privileges, descriptors ---------------------------------------------
    $c = New-ProbeTask 'Identity' 'identity' 0
    Result '1 /Create SYSTEM one-shot' ($c.Code -eq 0) "exit $($c.Code)"
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $r = Schtasks @('/Run', '/TN', "$Folder\Identity")
    $ack = $sw.Elapsed.TotalSeconds
    $started = Wait-File (Join-Path $reports 'identity.done') 60
    Result '2 /Run acknowledged, then started' (($r.Code -eq 0) -and $started) ("ack {0:N2}s, done after {1}s" -f $ack, $started)
    if ($started) {
        $user = Get-Content (Join-Path $reports 'identity.user') -Raw
        Result '1 runs as LocalSystem (S-1-5-18)' ($user -match 'S-1-5-18') $user.Trim()
        $priv = Get-Content (Join-Path $reports 'identity.priv') -Raw
        Result '1 holds SeTcbPrivilege (WTSQueryUserToken)' ($priv -match 'SeTcbPrivilege') 'from whoami /priv'
        $cwd = (Get-Content (Join-Path $reports 'identity.cwd') -Raw).Trim()
        Result '1 working directory (the updater uses absolute paths only)' $true $cwd
        $args1 = (Get-Content (Join-Path $reports 'identity.args') -Raw).Trim()
        Result '1 arguments arrive intact (path with spaces)' ($args1 -match '--update-run recover-0{8}-') $args1
    }
    $svc = New-Object -ComObject 'Schedule.Service'; $svc.Connect()
    $f = $svc.GetFolder("\$Folder")
    Result '1 folder security descriptor' $true $f.GetSecurityDescriptor(0xF)
    $t = $f.GetTask('Identity')
    Result '1 task security descriptor (no write for Users/Authenticated Users expected)' `
        (-not ($t.GetSecurityDescriptor(0xF) -match '\(A;[^;]*;[^;]*(GA|GW|FA|FW)[^;]*;;;(BU|AU)\)')) $t.GetSecurityDescriptor(0xF)
    $xml = [xml]$t.Xml
    $s = $xml.Task.Settings
    Result '2 stored one-shot settings' $true ("StartBoundary={0}; DisallowStartIfOnBatteries={1}; StopIfGoingOnBatteries={2}; RunOnlyIfIdle={3}; ExecutionTimeLimit={4}; MultipleInstancesPolicy={5}" -f `
        $xml.Task.Triggers.TimeTrigger.StartBoundary, $s.DisallowStartIfOnBatteries, $s.StopIfGoingOnBatteries, $s.RunOnlyIfIdle, $s.ExecutionTimeLimit, $s.MultipleInstancesPolicy)
    Write-Host '      MANUAL: as an ordinary (non-admin) user run'
    Write-Host "        schtasks /Change /TN $Folder\Identity /TR C:\Windows\System32\notepad.exe"
    Write-Host '      and expect "Access is denied"; also try creating a task in \Thermo\ as that user.'

    # --- 2. /Run with a missing image; abandoned one-shot does not start again -----------------------
    $c = Schtasks @('/Create', '/F', '/RU', 'SYSTEM', '/RL', 'HIGHEST', '/TN', "$Folder\Missing", '/TR', (Join-Path $Work 'missing\nothing.exe'), '/SC', 'ONCE', '/ST', '00:00')
    $r = Schtasks @('/Run', '/TN', "$Folder\Missing")
    Start-Sleep -Seconds 5
    $last = (Get-ScheduledTaskInfo -TaskPath "\$Folder\" -TaskName 'Missing').LastTaskResult
    Result '2 /Run with a missing image: acknowledged though it cannot start' $true ("create {0}, run {1}, LastTaskResult 0x{2:X}" -f $c.Code, $r.Code, $last)
    $before = @(Get-Content (Join-Path $reports 'identity.starts')).Count
    Start-Sleep -Seconds $ObserveSeconds
    $after = @(Get-Content (Join-Path $reports 'identity.starts')).Count
    Result "2 abandoned one-shot did not start again in $ObserveSeconds s" ($after -eq $before) "starts $before -> $after (reboot behaviour: re-run after a restart, see the docs)"

    # --- 3. concurrency ------------------------------------------------------------------------------
    New-ProbeTask 'RunA' 'run-a' 20 | Out-Null
    New-ProbeTask 'RunB' 'run-b' 20 | Out-Null
    Schtasks @('/Run', '/TN', "$Folder\RunA") | Out-Null
    Schtasks @('/Run', '/TN', "$Folder\RunB") | Out-Null
    $a = Wait-File (Join-Path $reports 'run-a.starts') 30; $b = Wait-File (Join-Path $reports 'run-b.starts') 30
    Result '3 two per-run tasks start concurrently' ($a -and $b) "A after $a s, B after $b s"
    $r2 = Schtasks @('/Run', '/TN', "$Folder\RunA")
    Wait-File (Join-Path $reports 'run-a.done') 60 | Out-Null
    Start-Sleep -Seconds 3
    $n = @(Get-Content (Join-Path $reports 'run-a.starts')).Count
    Result '3 second /Run of a running task (IgnoreNew: one start)' ($n -eq 1) "second /Run exit $($r2.Code); starts $n"

    # --- 4. a probe that accepts and dies; deletion; missing-task exit codes ---------------------------
    New-ProbeTask 'Dies' 'dies' 0 'accept-and-die' | Out-Null
    Schtasks @('/Run', '/TN', "$Folder\Dies") | Out-Null
    Wait-File (Join-Path $reports 'dies.accepted') 30 | Out-Null
    Start-Sleep -Seconds 5
    $info = Get-ScheduledTaskInfo -TaskPath "\$Folder\" -TaskName 'Dies'
    $starts = @(Get-Content (Join-Path $reports 'dies.starts')).Count
    Result '4 a task that dies after accepting is not restarted by the scheduler' ($starts -eq 1) ("LastTaskResult {0}; starts {1} - the waiting caller must hand it again (finding 15)" -f $info.LastTaskResult, $starts)
    $d = Schtasks @('/Delete', '/F', '/TN', "$Folder\Dies")
    $q = Schtasks @('/Query', '/TN', "$Folder\Dies")
    $d2 = Schtasks @('/Delete', '/F', '/TN', "$Folder\Dies")
    Result '4 /Delete, then /Query and /Delete of the missing task' (($d.Code -eq 0) -and ($q.Code -ne 0)) "delete $($d.Code); query missing $($q.Code); delete missing $($d2.Code)"
}
finally {
    foreach ($n in 'Identity', 'Missing', 'RunA', 'RunB', 'Dies') { Schtasks @('/Delete', '/F', '/TN', "$Folder\$n") | Out-Null }
    try {
        $svc = New-Object -ComObject 'Schedule.Service'; $svc.Connect()
        $svc.GetFolder('\').DeleteFolder($Folder, 0)
    } catch { Write-Host "note: folder \$Folder not removed: $_" }
    $left = Get-ScheduledTask -TaskPath "\$Folder\" -ErrorAction SilentlyContinue
    Write-Host ("cleanup: {0} test task(s) left; reports kept in {1}" -f @($left).Count, $Work)
}
$results | Export-Csv -NoTypeInformation -Path (Join-Path $Work 'results.csv')
$failed = @($results | Where-Object { -not $_.Ok }).Count
Write-Host ("{0} checks, {1} failed; not covered here: reboot of the machine, ordinary-user DACL (manual), the" -f $results.Count, $failed)
Write-Host 'updater end to end (run Tools/test-update-sim-windows.ps1 for that, and a real update only when approved).'
exit ([int]($failed -gt 0))
