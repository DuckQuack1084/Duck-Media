param(
    [switch]$Register,
    [switch]$Unregister,
    [string]$Extensions = "",
    [switch]$Ensure,
    [string]$Executable = ""
)

$ErrorActionPreference = "Stop"
$extensionsProvided = $PSBoundParameters.ContainsKey('Extensions')
$root = Split-Path -Parent $PSScriptRoot
$packageRoot = Join-Path $root "Duck Media"
if (-not (Test-Path (Join-Path $root "duck-media.exe") -PathType Leaf) -and
    (Test-Path (Join-Path $packageRoot "duck-media.exe") -PathType Leaf)) {
    $root = $packageRoot
}
$executable = if ($Executable) { $Executable } else { Join-Path $root "duck-media.exe" }
$icon = Join-Path (Split-Path -Parent $executable) "duck-media.ico"
if (-not ($Register -or $Unregister)) { $Register = $true }
if ($Register -and $Unregister) { throw "Choose either -Register or -Unregister." }

$imageExtensions = @("apng", "avif", "bmp", "dds", "dpx", "exr", "ff", "fit", "fits", "fts", "gif", "hdr", "heic", "heif", "ico", "j2k", "jfif", "jif", "jpe", "jpeg", "jpf", "jp2", "jpg", "jpx", "pam", "pbm", "pcx", "pgm", "png", "pnm", "ppm", "psd", "qoi", "ras", "sgi", "tga", "tif", "tiff", "webp", "xbm", "xpm")
$videoExtensions = @("3g2", "3gp", "asf", "avi", "divx", "f4v", "flv", "m2t", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "mts", "mxf", "ogv", "rm", "rmvb", "ts", "vob", "webm", "wmv")
$allExtensions = @($imageExtensions + $videoExtensions)
$selectedExtensions = [System.Collections.Generic.HashSet[string]]::new()
if (-not $extensionsProvided -or [string]::IsNullOrWhiteSpace($Extensions)) {
    foreach ($extension in $allExtensions) { [void]$selectedExtensions.Add($extension) }
} elseif ($Extensions.Trim() -ne "__none__") {
    foreach ($token in ($Extensions -split '[,\s;]+')) {
        $extension = $token.Trim().TrimStart('.').ToLowerInvariant()
        if ($extension -eq "") { continue }
        if ($allExtensions -notcontains $extension) {
            throw "Unsupported file extension: $token"
        }
        [void]$selectedExtensions.Add($extension)
    }
}
$imageProgId = "DuckImage.Image"
$videoProgId = "DuckImage.Video"
$registeredAppName = "Duck Media"
$legacyRegisteredAppName = "Duck Image"
$registeredAppsPath = "HKCU:\Software\RegisteredApplications"
$capabilitiesReference = "Software\DuckImage\Capabilities"
$capabilitiesPath = "HKCU:\Software\DuckImage\Capabilities"
$appPath = "HKCU:\Software\Classes\Applications\duck-media.exe"
$appPaths = "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\duck-media.exe"
$legacyAppPath = "HKCU:\Software\Classes\Applications\duck-image.exe"
$legacyAppPaths = "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\duck-image.exe"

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

function Remove-LegacyRegisteredApp {
    $registeredApps = Get-Item -LiteralPath $registeredAppsPath -ErrorAction SilentlyContinue
    if ($registeredApps -and $registeredApps.GetValue($legacyRegisteredAppName) -eq $capabilitiesReference) {
        Remove-ItemProperty -LiteralPath $registeredAppsPath -Name $legacyRegisteredAppName -ErrorAction SilentlyContinue
    }
}

function Notify-ShellAssociationsChanged {
    if (-not ('DuckMediaShellNotify' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class DuckMediaShellNotify {
    [DllImport("shell32.dll")]
    private static extern void SHChangeNotify(int eventId, int flags, IntPtr item1, IntPtr item2);

    public static void AssociationsChanged() {
        SHChangeNotify(0x08000000, 0x0000, IntPtr.Zero, IntPtr.Zero);
    }
}
'@
    }
    [DuckMediaShellNotify]::AssociationsChanged()
}

if ($Register) {
    if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
        throw "Duck Media executable was not found at $executable"
    }
    if (-not (Test-Path -LiteralPath $icon -PathType Leaf)) {
        throw "Duck Media icon was not found at $icon"
    }

    $executable = (Resolve-Path -LiteralPath $executable).Path
    $icon = (Resolve-Path -LiteralPath $icon).Path
    $root = Split-Path -Parent $executable
    $openCommand = '"' + $executable + '" "%1"'
    $iconLocation = '"' + $icon + '",0'
    $exeIconLocation = '"' + $executable + '",0'

    if ($Ensure) {
        $registeredApps = Get-Item -LiteralPath $registeredAppsPath -ErrorAction SilentlyContinue
        $registered = if ($registeredApps) { $registeredApps.GetValue($registeredAppName) }
        $existing = Get-Item -LiteralPath "$capabilitiesPath\FileAssociations" -ErrorAction SilentlyContinue
        $existingNames = if ($existing) { @($existing.GetValueNames()) } else { @() }
        $matches = ($registered -eq $capabilitiesReference) -and (@($existingNames).Count -eq $selectedExtensions.Count)
        foreach ($extension in $selectedExtensions) {
            $progId = if ($videoExtensions -contains $extension) { $videoProgId } else { $imageProgId }
            if (-not $existing -or $existing.GetValue(".$extension") -ne $progId) { $matches = $false; break }
            $openWith = Get-Item -LiteralPath "HKCU:\Software\Classes\.$extension\OpenWithProgids" -ErrorAction SilentlyContinue
            if (-not $openWith -or $openWith.GetValueNames() -notcontains $progId) { $matches = $false; break }
        }
        foreach ($class in @("HKCU:\Software\Classes\$imageProgId", "HKCU:\Software\Classes\$videoProgId", $appPath)) {
            $commandKey = Get-Item -LiteralPath "$class\shell\open\command" -ErrorAction SilentlyContinue
            if (-not $commandKey -or $commandKey.GetValue('') -ne $openCommand) { $matches = $false; break }
        }
        if ($matches) {
            Remove-LegacyRegisteredApp
            Write-Host "Duck Media registration is already current."
            return
        }
    }

    Remove-Item "HKCU:\Software\Classes\$imageProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "HKCU:\Software\Classes\$videoProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $appPath -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $capabilitiesPath -Recurse -Force -ErrorAction SilentlyContinue

    # Clear stale Duck Media Open With entries before applying the selection.
    foreach ($extension in $allExtensions) {
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $imageProgId -ErrorAction SilentlyContinue
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $videoProgId -ErrorAction SilentlyContinue
    }

    foreach ($entry in @(
        @{ ProgId = $imageProgId; Label = "Duck Media image" },
        @{ ProgId = $videoProgId; Label = "Duck Media video" }
    )) {
        $classPath = "HKCU:\Software\Classes\$($entry.ProgId)"
        Set-RegistryDefault $classPath $entry.Label
        Set-RegistryValue $classPath "FriendlyTypeName" $entry.Label
        Set-RegistryDefault "$classPath\DefaultIcon" $iconLocation
        Set-RegistryDefault "$classPath\shell\open\command" $openCommand
    }

    # Windows shows FriendlyAppName (or the executable's FileDescription
    # version resource) in Open With and Default Apps instead of the raw exe name.
    Set-RegistryDefault $appPath "Duck Media"
    Set-RegistryValue $appPath "FriendlyAppName" "Duck Media"
    Set-RegistryDefault "$appPath\DefaultIcon" $iconLocation
    Set-RegistryDefault "$appPath\shell\open\command" $openCommand

    Set-RegistryValue $capabilitiesPath "ApplicationName" "Duck Media"
    Set-RegistryValue $capabilitiesPath "ApplicationDescription" "Open photos, GIFs, and videos."
    Set-RegistryValue $capabilitiesPath "ApplicationIcon" $exeIconLocation
    Set-RegistryValue $registeredAppsPath $registeredAppName $capabilitiesReference

    foreach ($extension in $allExtensions) {
        if (-not $selectedExtensions.Contains($extension)) { continue }
        $progId = if ($videoExtensions -contains $extension) { $videoProgId } else { $imageProgId }
        Set-RegistryValue "$capabilitiesPath\FileAssociations" ".$extension" $progId
        Set-RegistryValue "$appPath\SupportedTypes" ".$extension" ""
        Set-RegistryValue "HKCU:\Software\Classes\.$extension\OpenWithProgids" $progId ""
    }

    Set-RegistryDefault $appPaths $executable
    Set-RegistryValue $appPaths "Path" $root
    # Windows defaults can still refer to the old Applications executable key.
    if (Test-Path -LiteralPath $legacyAppPath) {
        Set-RegistryValue $legacyAppPath "FriendlyAppName" "Duck Media"
        Set-RegistryDefault "$legacyAppPath\DefaultIcon" $iconLocation
        Set-RegistryDefault "$legacyAppPath\shell\open\command" $openCommand
    }
    if (Test-Path -LiteralPath $legacyAppPaths) {
        Set-RegistryDefault $legacyAppPaths $executable
        Set-RegistryValue $legacyAppPaths "Path" $root
    }
    Remove-LegacyRegisteredApp
    Notify-ShellAssociationsChanged
    Write-Host "Duck Media was registered for $($selectedExtensions.Count) selected file type(s) on this Windows account."
} else {
    Remove-Item "HKCU:\Software\Classes\$imageProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "HKCU:\Software\Classes\$videoProgId" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $appPath -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $appPaths -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item $legacyAppPath, $legacyAppPaths -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "HKCU:\Software\DuckImage" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-ItemProperty $registeredAppsPath $registeredAppName -ErrorAction SilentlyContinue
    foreach ($extension in $imageExtensions) {
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $imageProgId -ErrorAction SilentlyContinue
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $videoProgId -ErrorAction SilentlyContinue
    }
    foreach ($extension in $videoExtensions) {
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $videoProgId -ErrorAction SilentlyContinue
        Remove-ItemProperty "HKCU:\Software\Classes\.$extension\OpenWithProgids" $imageProgId -ErrorAction SilentlyContinue
    }
    Remove-LegacyRegisteredApp
    Notify-ShellAssociationsChanged
    Write-Host "Duck Media registration was removed for this Windows account."
}
