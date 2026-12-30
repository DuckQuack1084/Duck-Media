# Builds Duck Media Setup.exe: a per-user Windows installer that bundles the
# packaged Duck Media folder (app + FFmpeg + icons + licenses + uninstaller).
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$version = (Select-String -Path (Join-Path $root "Cargo.toml") -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw "Could not read the Duck Media version from Cargo.toml." }
$env:RUSTUP_HOME = Join-Path $root ".rustup"
$env:CARGO_HOME = Join-Path $root ".cargo"
$env:TEMP = Join-Path $root ".build\temp"
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
$env:Path = "$env:CARGO_HOME\bin;$env:Path"

$cargo = Join-Path $env:CARGO_HOME "bin\cargo.exe"
if (-not (Test-Path $cargo)) {
    & (Join-Path $PSScriptRoot "bootstrap.ps1") -Rust
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

$dist = Join-Path $root "Duck Media"
$required = @(
    "duck-media.exe", "duck-media.ico", "icons-LICENSE.txt", "LICENSE.txt",
    "binaries\ffmpeg.exe", "binaries\ffprobe.exe", "binaries\FFmpeg-LICENSE.txt",
    "tools\register-file-types.ps1"
)
foreach ($item in $required) {
    if (-not (Test-Path -LiteralPath (Join-Path $dist $item))) {
        throw "Missing packaged file '$item'. Run tools\package.ps1 first."
    }
}

$manifest = Join-Path $PSScriptRoot "installer\Cargo.toml"
& $cargo build --release --locked --offline --manifest-path $manifest
if ($LASTEXITCODE -ne 0) { throw "Installer build failed." }

$release = Join-Path $root ".build\target\release"
$work = Join-Path $root ".build\installer-work"
New-Item -ItemType Directory -Force -Path $work | Out-Null
$stub = Join-Path $work "duck-media-setup-stub.exe"
Copy-Item (Join-Path $release "duck-media-setup.exe") $stub -Force
. (Join-Path $PSScriptRoot "embed-icon.ps1")
Embed-DuckIcon -Exe $stub -Icon (Join-Path $dist "duck-media.ico")
Embed-DuckVersionInfo -Exe $stub -Version $version -Description "Duck Media Setup" -OriginalFilename "duck-media-setup.exe" -InternalName "duck-media-setup"

$uninstaller = Join-Path $work "duck-uninstaller.exe"
Copy-Item (Join-Path $release "duck-uninstaller.exe") $uninstaller -Force
Embed-DuckIcon -Exe $uninstaller -Icon (Join-Path $dist "duck-media.ico")
Embed-DuckVersionInfo -Exe $uninstaller -Version $version -Description "Duck Media Uninstaller" -OriginalFilename "duck-uninstaller.exe" -InternalName "duck-uninstaller"

$output = Join-Path $root "Duck Media Setup.exe"
& python (Join-Path $PSScriptRoot "package_installer.py") `
    --stub $stub `
    --uninstaller $uninstaller `
    --source $dist `
    --output $output
if ($LASTEXITCODE -ne 0) { throw "Installer packaging failed." }
Write-Host "Installer ready: $output"
