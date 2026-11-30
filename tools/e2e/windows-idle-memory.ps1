# marsad's idle memory on Windows, for the `marsad size` job: the Windows
# half of the memory budget of ADR 0028, section 9. `ps` and `/proc`,
# which tools/e2e/db-browser.sh reads, do not exist on Windows, so that
# script's step skips it. PowerShell's Get-Process reads another
# program's memory there:
# - WorkingSet64: the pages the daemon has in RAM, what `ps` reports as
#   RSS on Linux and macOS.
# - PrivateMemorySize64: the daemon's private bytes.
#
# The same measure as on the other systems: the median of 3 runs, 60 s
# after a start in a fresh data folder under the runner's temp, the
# browser never opened. The numbers are recorded only: no limit fails
# the job. The script fails only when marsad does not start or its
# memory cannot be read.
#
# Needs: MARSAD_NEW (the marsad of this change), MARSAD_BASE (the
# baseline's), RUNNER_TEMP (each run gets its own folder there).

#Requires -Version 7.2
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:CI -ne 'true' -or $env:GITHUB_ACTIONS -ne 'true') {
    [Console]::Error.WriteLine('This script starts marsad several times. It runs only on a GitHub runner (CI=true).')
    exit 2
}

function Fail([string]$Text) { throw "FAIL: $Text" }

foreach ($name in 'MARSAD_NEW', 'MARSAD_BASE', 'RUNNER_TEMP') {
    if (-not (Get-Item "Env:$name" -ErrorAction SilentlyContinue)) { Fail "$name is not set" }
}
if (-not (Test-Path -LiteralPath $env:MARSAD_NEW)) { Fail "MARSAD_NEW ($env:MARSAD_NEW) does not exist" }
if (-not (Test-Path -LiteralPath $env:MARSAD_BASE)) { Fail "MARSAD_BASE ($env:MARSAD_BASE) does not exist" }

$script:Daemon = $null

# marsad ($Exe) with the data folder $Data, once its API answers: the
# port and the token land in run\daemon.json. The process is in
# $script:Daemon, its output in files next to $Data, printed when it
# never answers.
function Start-Marsad([string]$Exe, [string]$Data) {
    $out = "$Data.out.log"
    $err = "$Data.err.log"
    $script:Daemon = Start-Process -FilePath $Exe -ArgumentList @('--data-dir', $Data) `
        -RedirectStandardOutput $out -RedirectStandardError $err -PassThru
    # Keeps the handle, so HasExited is true after the exit.
    $null = $script:Daemon.Handle
    $ready = Join-Path $Data 'run\daemon.json'
    for ($i = 1; $i -le 150; $i++) {
        if ($script:Daemon.HasExited) { break }
        if (Test-Path -LiteralPath $ready) { return }
        Start-Sleep -Milliseconds 100
    }
    foreach ($file in $out, $err) {
        if (Test-Path -LiteralPath $file) {
            Write-Host "--- $file"
            Get-Content -LiteralPath $file | Out-Host
        }
    }
    Fail "marsad ($Exe) did not answer within 15 s"
}

# The daemon's memory now, in KiB. A fresh Get-Process each time: the
# object holds the values of the moment it was made.
function Get-MemoryKib {
    $p = Get-Process -Id $script:Daemon.Id -ErrorAction Stop
    return [pscustomobject]@{
        WorkingSet = [int64][math]::Round($p.WorkingSet64 / 1KB)
        Private    = [int64][math]::Round($p.PrivateMemorySize64 / 1KB)
    }
}

# A hard kill: Windows has no SIGTERM. At idle the daemon started no
# child process, and every run's data folder is a temp folder that this
# run throws away, so there is nothing to save.
function Stop-Marsad {
    if ($script:Daemon -and -not $script:Daemon.HasExited) {
        Stop-Process -Id $script:Daemon.Id -Force -ErrorAction SilentlyContinue
        $script:Daemon.WaitForExit()
    }
}

# The median of 3 runs of $Exe, 60 s after each start, in fresh data
# folders named with $Label.
function Get-IdleKib([string]$Exe, [string]$Label) {
    $runs = @()
    for ($n = 1; $n -le 3; $n++) {
        $data = Join-Path $env:RUNNER_TEMP ("idle-$Label-$n-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
        try {
            Start-Marsad $Exe $data
            Start-Sleep -Seconds 60
            $runs += Get-MemoryKib
        } finally {
            Stop-Marsad
        }
        $last = $runs[-1]
        Write-Host ("  run {0}: working set {1} KiB, private {2} KiB" -f $n, $last.WorkingSet, $last.Private)
    }
    return [pscustomobject]@{
        WorkingSet = @($runs | ForEach-Object WorkingSet | Sort-Object)[1]
        Private    = @($runs | ForEach-Object Private | Sort-Object)[1]
    }
}

Write-Host ''
Write-Host '===== marsad idle on Windows: the median of 3 runs, 60 s after the start ====='
$base = Get-IdleKib $env:MARSAD_BASE 'baseline'
$new = Get-IdleKib $env:MARSAD_NEW 'new'

$workingGrowth = $new.WorkingSet - $base.WorkingSet
$privateGrowth = $new.Private - $base.Private
Write-Host ''
Write-Host ("idle (Windows, recorded only): working set {0} KiB at the baseline, {1} KiB at this change ({2:+#;-#;0} KiB)" -f `
    $base.WorkingSet, $new.WorkingSet, $workingGrowth)
Write-Host ("idle (Windows, recorded only): private    {0} KiB at the baseline, {1} KiB at this change ({2:+#;-#;0} KiB)" -f `
    $base.Private, $new.Private, $privateGrowth)
exit 0
