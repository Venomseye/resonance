# Build dist\Resonance-Setup-x86_64.exe from dist\Resonance with Inno Setup 6.
# Run after scripts/package-windows.sh. The version comes from resonance/Cargo.toml.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

$iscc = @(
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw 'ISCC.exe not found. Install it with: winget install JRSoftware.InnoSetup' }

if (-not (Test-Path "$root\dist\Resonance\bin\resonance.exe")) {
    throw 'dist\Resonance is missing. Run scripts/package-windows.sh first.'
}

$version = (Select-String -Path "$root\resonance\Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
& $iscc /Q "/DAppVersion=$version" "$root\scripts\windows-installer.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed with exit code $LASTEXITCODE" }
Get-Item "$root\dist\Resonance-Setup-x86_64.exe" | Select-Object Name, Length
