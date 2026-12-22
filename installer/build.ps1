# Builds the installer and the portable zip into target\installer. Needs Inno Setup 6.
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."

$version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages[0].version
$iscc = @(
    (Get-Command iscc -ErrorAction SilentlyContinue).Source
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 not found. Install it with: winget install JRSoftware.InnoSetup' }

cargo build --release --locked
if ($LASTEXITCODE) { throw 'cargo build failed' }
& $iscc /Qp "/DAppVersion=$version" installer\sift.iss
if ($LASTEXITCODE) { throw 'Inno Setup failed' }

Compress-Archive -Force -DestinationPath "target\installer\sift-$version-portable.zip" `
    -Path target\release\sift-gui.exe, target\release\sift.exe, LICENSE, README.md
Get-ChildItem "target\installer\sift-$version-*" | Select-Object FullName, Length
