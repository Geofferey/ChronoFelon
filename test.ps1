# SPDX-License-Identifier: GPL-3.0-only
# Runs dist\clock-check(-x86).exe under dist\clockblocker.exe with each option and reads the dates it prints.
# Build first (build.ps1). --admin is not covered: Windows asks the player for it.
$ErrorActionPreference = 'Stop'
$dist = Join-Path $PSScriptRoot 'dist'
$starter = Join-Path $dist 'clockblocker.exe'
$failed = 0
function Test-That([bool]$ok, [string]$what) {
    if ($ok) { "ok    $what" } else { "FAIL  $what"; $script:failed++ }
}
# The year each clock call printed, before and after clock-check's "again" line.
function Get-Years($lines) {
    $years = @{ first = @(); again = @() }; $part = 'first'
    foreach ($line in $lines) {
        if ($line -eq 'again') { $part = 'again' }
        elseif ($line -match ': (\d{4})-\d\d-\d\d ') { $years[$part] += [int]$Matches[1] }
    }
    $years
}
function Test-Years($years, [int]$want) { $years.Count -ge 6 -and @($years | Where-Object { $_ -ne $want }).Count -eq 0 }
$real = (Get-Date).Year

foreach ($name in 'clock-check.exe', 'clock-check-x86.exe') {
    $check = Join-Path $dist $name
    $y = Get-Years (& $starter --date 2009-07-01T12:00:00 --wait -- "$check")
    Test-That (Test-Years $y.first 2009) "$name --date"
    $y = Get-Years (& $starter --offset -3years --fixed --wait -- "$check")
    Test-That (Test-Years $y.first ($real - 3)) "$name --offset"
    $y = Get-Years (& $starter --date 2009-07-01 --wait -- "$check" --spawn "$check")
    Test-That ($y.first.Count -ge 12 -and (Test-Years $y.first 2009)) "$name the program it starts"
    $y = Get-Years (& $starter --date 2009-07-01 --return-after 1 --wait -- "$check" --again 2)
    Test-That ((Test-Years $y.first 2009) -and (Test-Years $y.again $real)) "$name --return-after"
    $lines = & $starter --date 2009-07-01 --late --start-in $env:SystemRoot --wait -- "$check" --again 3
    $y = Get-Years $lines
    Test-That ((Test-Years $y.first $real) -and (Test-Years $y.again 2009)) "$name --late"
    Test-That ($lines -contains "folder: $env:SystemRoot") "$name --start-in"

    $out = New-TemporaryFile
    $program = Start-Process $check '--again 3' -PassThru -NoNewWindow -RedirectStandardOutput $out
    Start-Sleep -Milliseconds 700
    & $starter --date 2009-07-01 --attach $program.Id
    Test-That ($LASTEXITCODE -eq 0) "$name --attach"
    & $starter --date 2010-07-01 --attach $program.Id 2>$null
    Test-That ($LASTEXITCODE -eq 5) "$name a second --attach is refused"
    $program.WaitForExit()
    $y = Get-Years (Get-Content $out)
    Remove-Item $out
    Test-That ((Test-Years $y.first $real) -and (Test-Years $y.again 2009)) "$name the date after --attach"
}
& $starter --date 2009-07-01 --unknown -- "$check" 2>$null
Test-That ($LASTEXITCODE -eq 2) 'an unknown option is refused'
if ($failed) { throw "$failed checks failed" }
