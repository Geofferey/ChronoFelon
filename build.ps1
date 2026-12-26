# SPDX-License-Identifier: GPL-3.0-only
# Builds both architectures and gathers what a release ships into dist\ under their final names:
#   clockblocker.exe, clockblocker_x64.dll        (64-bit)
#   clockblocker-x86.exe, clockblocker_x86.dll    (32-bit)
# plus clock-check.exe / clock-check-x86.exe for the tests, and SHA256SUMS.txt.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
foreach ($target in 'x86_64-pc-windows-msvc', 'i686-pc-windows-msvc') {
    cargo build --release --target $target
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed for $target" }
}
$dist = Join-Path $PSScriptRoot 'dist'
if (Test-Path $dist) { Remove-Item $dist -Recurse -Force }
New-Item -ItemType Directory $dist | Out-Null
$x64 = 'target\x86_64-pc-windows-msvc\release'
$x86 = 'target\i686-pc-windows-msvc\release'
Copy-Item "$x64\clockblocker.exe" "$dist\clockblocker.exe"
Copy-Item "$x64\clockblocker_hook.dll" "$dist\clockblocker_x64.dll"
Copy-Item "$x86\clockblocker.exe" "$dist\clockblocker-x86.exe"
Copy-Item "$x86\clockblocker_hook.dll" "$dist\clockblocker_x86.dll"
Copy-Item "$x64\clock-check.exe" "$dist\clock-check.exe"
Copy-Item "$x86\clock-check.exe" "$dist\clock-check-x86.exe"
Get-ChildItem $dist -File | Where-Object Name -NotLike 'clock-check*' | Sort-Object Name | ForEach-Object {
    "{0}  {1}" -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.Name
} | Set-Content "$dist\SHA256SUMS.txt" -Encoding ascii
Get-ChildItem $dist | Format-Table Name, Length -AutoSize
