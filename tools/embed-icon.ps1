# Embeds the Duck Image .ico resources into a Windows executable.
# Usage: . .\tools\embed-icon.ps1; Embed-DuckIcon -Exe path\to\app.exe -Icon path\to\duck-image.ico
$ErrorActionPreference = "Stop"
$iconResourceSource = @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;

public static class DuckImageResourceWriter {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr BeginUpdateResource(string fileName, bool deleteExistingResources);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool UpdateResource(IntPtr update, IntPtr type, IntPtr name, ushort language, byte[] data, uint size);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool EndUpdateResource(IntPtr update, bool discard);

    private static IntPtr ResourceId(int id) { return new IntPtr(id); }

    public static void Embed(string executable, string iconPath) {
        byte[] icon = File.ReadAllBytes(iconPath);
        if (icon.Length < 6 || BitConverter.ToUInt16(icon, 0) != 0 || BitConverter.ToUInt16(icon, 2) != 1) {
            throw new InvalidDataException("The Duck Image ICO file is invalid.");
        }
        int count = BitConverter.ToUInt16(icon, 4);
        if (count < 1 || icon.Length < 6 + count * 16) {
            throw new InvalidDataException("The Duck Image ICO file has no images.");
        }

        var images = new List<byte[]>(count);
        byte[] group = new byte[6 + count * 14];
        group[2] = 1;
        group[4] = (byte)(count & 0xFF);
        group[5] = (byte)((count >> 8) & 0xFF);

        for (int i = 0; i < count; i++) {
            int entry = 6 + i * 16;
            int imageSize = BitConverter.ToInt32(icon, entry + 8);
            int imageOffset = BitConverter.ToInt32(icon, entry + 12);
            if (imageSize <= 0 || imageOffset < 0 || imageOffset + imageSize > icon.Length) {
                throw new InvalidDataException("The Duck Image ICO image data is invalid.");
            }
            byte[] image = new byte[imageSize];
            Array.Copy(icon, imageOffset, image, 0, imageSize);
            images.Add(image);

            int groupEntry = 6 + i * 14;
            group[groupEntry] = icon[entry];
            group[groupEntry + 1] = icon[entry + 1];
            group[groupEntry + 2] = icon[entry + 2];
            group[groupEntry + 3] = icon[entry + 3];
            ushort planes = BitConverter.ToUInt16(icon, entry + 4);
            if (planes == 0) { planes = 1; }
            Array.Copy(BitConverter.GetBytes(planes), 0, group, groupEntry + 4, 2);
            Array.Copy(icon, entry + 6, group, groupEntry + 6, 2);
            Array.Copy(BitConverter.GetBytes(imageSize), 0, group, groupEntry + 8, 4);
            ushort resourceId = (ushort)(i + 1);
            Array.Copy(BitConverter.GetBytes(resourceId), 0, group, groupEntry + 12, 2);
        }

        IntPtr update = BeginUpdateResource(executable, false);
        if (update == IntPtr.Zero) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
        bool completed = false;
        try {
            for (int i = 0; i < count; i++) {
                byte[] image = images[i];
                if (!UpdateResource(update, ResourceId(3), ResourceId(i + 1), 1033, image, (uint)image.Length)) {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
            }
            if (!UpdateResource(update, ResourceId(14), ResourceId(1), 1033, group, (uint)group.Length)) {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            completed = true;
        } finally {
            if (!EndUpdateResource(update, !completed)) {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }
        }
    }

    private static void WriteU16(byte[] buffer, int offset, ushort value) {
        Array.Copy(BitConverter.GetBytes(value), 0, buffer, offset, 2);
    }

    private static void WriteU32(byte[] buffer, int offset, uint value) {
        Array.Copy(BitConverter.GetBytes(value), 0, buffer, offset, 4);
    }

    private static int Align4(int value) {
        return (value + 3) & ~3;
    }

    private static byte[] BuildVersionNode(
        string key,
        ushort valueLength,
        ushort type,
        byte[] value,
        params byte[][] children
    ) {
        byte[] keyBytes = Encoding.Unicode.GetBytes(key + "\0");
        int valueOffset = Align4(6 + keyBytes.Length);
        int valueSize = value == null ? 0 : value.Length;
        int childrenOffset = Align4(valueOffset + valueSize);
        int total = children.Length == 0 ? valueOffset + valueSize : childrenOffset;
        foreach (byte[] child in children) {
            total += Align4(child.Length);
        }
        byte[] block = new byte[total];
        WriteU16(block, 0, (ushort)total);
        WriteU16(block, 2, valueLength);
        WriteU16(block, 4, type);
        Array.Copy(keyBytes, 0, block, 6, keyBytes.Length);
        if (value != null) {
            Array.Copy(value, 0, block, valueOffset, value.Length);
        }
        int position = childrenOffset;
        foreach (byte[] child in children) {
            Array.Copy(child, 0, block, position, child.Length);
            position += Align4(child.Length);
        }
        return block;
    }

    private static byte[] BuildVersionString(string key, string value) {
        byte[] valueBytes = Encoding.Unicode.GetBytes(value + "\0");
        return BuildVersionNode(key, (ushort)(valueBytes.Length / 2), 1, valueBytes);
    }

    private static ushort ParseVersionPart(string[] parts, int index) {
        if (index >= parts.Length || parts[index].Length == 0) { return 0; }
        ushort value;
        if (!ushort.TryParse(parts[index], out value)) {
            throw new FormatException("Invalid Duck Image version: " + string.Join(".", parts));
        }
        return value;
    }

    public static void EmbedVersionInfo(
        string executable,
        string version,
        string description,
        string originalFilename,
        string internalName
    ) {
        string[] parts = version.Split('.');
        ushort major = ParseVersionPart(parts, 0);
        ushort minor = ParseVersionPart(parts, 1);
        ushort build = ParseVersionPart(parts, 2);
        ushort revision = ParseVersionPart(parts, 3);
        uint versionMS = ((uint)major << 16) | minor;
        uint versionLS = ((uint)build << 16) | revision;

        byte[] fixedInfo = new byte[52];
        WriteU32(fixedInfo, 0, 0xFEEF04BDu);
        WriteU32(fixedInfo, 4, 0x00010000u);
        WriteU32(fixedInfo, 8, versionMS);
        WriteU32(fixedInfo, 12, versionLS);
        WriteU32(fixedInfo, 16, versionMS);
        WriteU32(fixedInfo, 20, versionLS);
        WriteU32(fixedInfo, 24, 0x0000003Fu);
        WriteU32(fixedInfo, 28, 0u);
        WriteU32(fixedInfo, 32, 0x00040004u);
        WriteU32(fixedInfo, 36, 1u);
        WriteU32(fixedInfo, 40, 0u);
        WriteU32(fixedInfo, 44, 0u);
        WriteU32(fixedInfo, 48, 0u);

        byte[] stringTable = BuildVersionNode(
            "040904B0",
            0,
            1,
            null,
            BuildVersionString("CompanyName", "DuckQuacky1084"),
            BuildVersionString("FileDescription", description),
            BuildVersionString("FileVersion", version),
            BuildVersionString("InternalName", internalName),
            BuildVersionString("LegalCopyright", "Copyright (c) 2026 DuckQuacky1084"),
            BuildVersionString("OriginalFilename", originalFilename),
            BuildVersionString("ProductName", "Duck Image"),
            BuildVersionString("ProductVersion", version)
        );
        byte[] stringFileInfo = BuildVersionNode("StringFileInfo", 0, 1, null, stringTable);
        byte[] translation = BuildVersionNode(
            "Translation",
            4,
            0,
            BitConverter.GetBytes(0x04B00409u)
        );
        byte[] varFileInfo = BuildVersionNode("VarFileInfo", 0, 1, null, translation);
        byte[] info = BuildVersionNode(
            "VS_VERSION_INFO",
            52,
            0,
            fixedInfo,
            stringFileInfo,
            varFileInfo
        );
        if ((info.Length & 3) != 0) {
            Array.Resize(ref info, Align4(info.Length));
        }

        IntPtr update = BeginUpdateResource(executable, false);
        if (update == IntPtr.Zero) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
        bool completed = false;
        try {
            if (!UpdateResource(update, ResourceId(16), ResourceId(1), 1033, info, (uint)info.Length)) {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            completed = true;
        } finally {
            if (!EndUpdateResource(update, !completed)) {
                throw new Win32Exception(Marshal.GetLastWin32Error());
            }
        }
    }
}
'@
if (-not ('DuckImageResourceWriter' -as [type])) {
    Add-Type -TypeDefinition $iconResourceSource -Language CSharp
}

function Embed-DuckIcon {
    param(
        [Parameter(Mandatory = $true)][string]$Exe,
        [Parameter(Mandatory = $true)][string]$Icon
    )
    [DuckImageResourceWriter]::Embed((Resolve-Path -LiteralPath $Exe).Path, (Resolve-Path -LiteralPath $Icon).Path)
}

function Embed-DuckVersionInfo {
    param(
        [Parameter(Mandatory = $true)][string]$Exe,
        [Parameter(Mandatory = $true)][string]$Version,
        [Parameter(Mandatory = $true)][string]$Description,
        [Parameter(Mandatory = $true)][string]$OriginalFilename,
        [Parameter(Mandatory = $true)][string]$InternalName
    )
    [DuckImageResourceWriter]::EmbedVersionInfo(
        (Resolve-Path -LiteralPath $Exe).Path,
        $Version,
        $Description,
        $OriginalFilename,
        $InternalName
    )
}
