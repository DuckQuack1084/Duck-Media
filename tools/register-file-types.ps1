param(
    [switch]$Register,
    [switch]$Unregister
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$packageRoot = Join-Path $root "Duck Image"
if (-not (Test-Path (Join-Path $root "duck-image.exe") -PathType Leaf) -and
    (Test-Path (Join-Path $packageRoot "duck-image.exe") -PathType Leaf)) {
    $root = $packageRoot
}
$executable = Join-Path $root "duck-image.exe"
$icon = Join-Path $root "duck-image.ico"
if (-not ($Register -or $Unregister)) { $Register = $true }
if ($Register -and $Unregister) { throw "Choose either -Register or -Unregister." }

$imageExtensions = @("apng", "avif", "bmp", "dds", "dpx", "exr", "ff", "fit", "fits", "fts", "gif", "hdr", "heic", "heif", "ico", "j2k", "jfif", "jif", "jpe", "jpeg", "jpf", "jp2", "jpg", "jpx", "pam", "pbm", "pcx", "pgm", "png", "pnm", "ppm", "psd", "qoi", "ras", "sgi", "tga", "tif", "tiff", "webp", "xbm", "xpm")
$videoExtensions = @("3g2", "3gp", "asf", "avi", "divx", "f4v", "flv", "m2t", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "mts", "mxf", "ogv", "rm", "rmvb", "ts", "vob", "webm", "wmv")
$imageProgId = "DuckImage.Image"
$videoProgId = "DuckImage.Video"
$registeredAppName = "Duck Image"
$capabilitiesPath = "HKCU:\Software\DuckImage\Capabilities"
$appPath = "HKCU:\Software\Classes\Applications\duck-image.exe"
$appPaths = "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\duck-image.exe"

function Set-RegistryValue {
    param(
        [string]$Path,
        [string]$Name,
        [string]$Value,
        [string]$Kind = "String"
    )
    $relativePath = $Path -replace '^HKCU:\\', ''
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($relativePath, $true)
    if ($null -eq $key) { throw "Could not open registry key $Path" }
    try {
        $valueKind = [Enum]::Parse([Microsoft.Win32.RegistryValueKind], $Kind, $true)
        $key.SetValue($Name, $Value, $valueKind)
    } finally {
        $key.Dispose()
    }
}

function Set-RegistryDefault {
    param([string]$Path, [string]$Value)
    $relativePath = $Path -replace '^HKCU:\\', ''
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($relativePath, $true)
    if ($null -eq $key) { throw "Could not open registry key $Path" }
    try {
        $key.SetValue('', $Value, [Microsoft.Win32.RegistryValueKind]::String)
    } finally {
        $key.Dispose()
    }
}

function Notify-ShellAssociationsChanged {
    if (-not ('DuckImageShellNotify' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class DuckImageShellNotify {
    [DllImport("shell32.dll")]
    private static extern void SHChangeNotify(int eventId, int flags, IntPtr item1, IntPtr item2);

    public static void AssociationsChanged() {
        SHChangeNotify(0x08000000, 0x0000, IntPtr.Zero, IntPtr.Zero);
    }
}
'@
    }
    [DuckImageShellNotify]::AssociationsChanged()
}

if ($Register) {
    if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
        throw "Duck Image executable was not found at $executable"
    }
    if (-not (Test-Path -LiteralPath $icon -PathType Leaf)) {
        throw "Duck Image icon was not found at $icon"
    }

    $executable = (Resolve-Path -LiteralPath $executable).Path
    $icon = (Resolve-Path -LiteralPath $icon).Path
    $root = Split-Path -Parent $executable
    $openCommand = '"' + $executable + '" "%1"'
    $iconLocation = '"' + $icon + '",0'
    $exeIconLocation = '"' + $executable + '",0'

    Remove-Item "HKCU:\Software\Classes\$imageProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "HKCU:\Software\Classes\$videoProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $appPath -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $capabilitiesPath -Recurse -Force -ErrorAction SilentlyContinue

    foreach ($entry in @(
        @{ ProgId = $imageProgId; Label = "Duck Image image" },
        @{ ProgId = $videoProgId; Label = "Duck Image video" }
    )) {
        $classPath = "HKCU:\Software\Classes\$($entry.ProgId)"
        Set-RegistryDefault $classPath $entry.Label
        Set-RegistryValue $classPath "FriendlyTypeName" $entry.Label
        Set-RegistryDefault "$classPath\DefaultIcon" $iconLocation
        Set-RegistryDefault "$classPath\shell\open\command" $openCommand
    }

    # Windows shows FriendlyAppName (or the executable's FileDescription
    # version resource) in Open With and Default Apps instead of the raw exe name.
    Set-RegistryDefault $appPath "Duck Image"
    Set-RegistryValue $appPath "FriendlyAppName" "Duck Image"
    Set-RegistryDefault "$appPath\DefaultIcon" $iconLocation
    Set-RegistryDefault "$appPath\shell\open\command" $openCommand

    Set-RegistryValue $capabilitiesPath "ApplicationName" "Duck Image"
    Set-RegistryValue $capabilitiesPath "ApplicationDescription" "A fast, native image, GIF, and video viewer."
    Set-RegistryValue $capabilitiesPath "ApplicationIcon" $exeIconLocation
    Set-RegistryValue "HKCU:\Software\RegisteredApplications" $registeredAppName "Software\DuckImage\Capabilities"

    foreach ($extension in $imageExtensions) {
        Set-RegistryValue "$capabilitiesPath\FileAssociations" ".$extension" $imageProgId
        Set-RegistryValue "$appPath\SupportedTypes" ".$extension" ""
        Set-RegistryValue "HKCU:\Software\Classes\.$extension\OpenWithProgids" $imageProgId ""
    }
    foreach ($extension in $videoExtensions) {
        Set-RegistryValue "$capabilitiesPath\FileAssociations" ".$extension" $videoProgId
        Set-RegistryValue "$appPath\SupportedTypes" ".$extension" ""
        Set-RegistryValue "HKCU:\Software\Classes\.$extension\OpenWithProgids" $videoProgId ""
    }

    Set-RegistryDefault $appPaths $executable
    Set-RegistryValue $appPaths "Path" $root
    Notify-ShellAssociationsChanged
    Write-Host "Duck Image was registered for this Windows account."
} else {
    Remove-Item "HKCU:\Software\Classes\$imageProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "HKCU:\Software\Classes\$videoProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $appPath -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $appPaths -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "HKCU:\Software\DuckImage" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-ItemProperty "HKCU:\Software\RegisteredApplications" $registeredAppName -ErrorAction SilentlyContinue
    foreach ($extension in $imageExtensions) {
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $imageProgId -ErrorAction SilentlyContinue
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $videoProgId -ErrorAction SilentlyContinue
    }
    foreach ($extension in $videoExtensions) {
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $videoProgId -ErrorAction SilentlyContinue
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $imageProgId -ErrorAction SilentlyContinue
    }
    Notify-ShellAssociationsChanged
    Write-Host "Duck Image registration was removed for this Windows account."
}
