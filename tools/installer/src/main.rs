#![windows_subsystem = "windows"]

//! Per-user installer for Duck Media.
//!
//! The setup executable carries its payload appended after the PE image:
//!
//!   stub | compressed files blob | index | footer (32 bytes)
//!
//! It needs no administrator rights: files go to a user-selected folder
//! (`%LOCALAPPDATA%\Programs\Duck Media` by default), shortcuts are created on
//! the Desktop and in the Start Menu, and an uninstall entry is added under HKCU.

use flate2::read::ZlibDecoder;
use std::ffi::{c_void, OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, UpdateWindow,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::UI::Controls::{
    BST_CHECKED, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, InitCommonControlsEx,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::Shell::{
    BFFM_INITIALIZED, BFFM_SETSELECTIONW, BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
    BROWSEINFOW, ILFree, SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

mod powershell;
const FOOTER_MAGIC: &[u8; 8] = b"DUCKIS01";
const FOOTER_LEN: usize = 32;
const VERSION: &str = env!("CARGO_PKG_VERSION");

const MB_OK: u32 = 0x0000_0000;
const MB_YESNO: u32 = 0x0000_0004;
const MB_ICONERROR: u32 = 0x0000_0010;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const MB_SETFOREGROUND: u32 = 0x0001_0000;
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDYES: i32 = 6;

const PBM_SETPOS: u32 = 0x0402;
const PBM_SETRANGE32: u32 = 0x0406;
const SS_NOPREFIX_STYLE: u32 = 0x0080;

const CTRL_PATH_EDIT: i32 = 101;
const CTRL_BROWSE: i32 = 102;
const CTRL_REGISTER: i32 = 103;
const CTRL_OPEN_DEFAULTS: i32 = 104;

const SETUP_WINDOW_CLASS: &str = "DuckMediaSetupDialog";
const PROGRESS_WINDOW_CLASS: &str = "DuckMediaSetupProgress";

static PROGRESS_WINDOW: AtomicI32 = AtomicI32::new(0);

struct Entry {
    path: String,
    size: u64,
    offset: u64,
    compressed_size: u64,
}

struct Payload<'a> {
    bytes: &'a [u8],
    blob_offset: usize,
    entries: Vec<Entry>,
}

struct Invocation {
    silent: bool,
    install_dir: Option<PathBuf>,
}

#[derive(Clone)]
struct SetupChoices {
    install_dir: PathBuf,
    register: bool,
    open_default_apps: bool,
}

struct SetupDialogState {
    result: Option<SetupChoices>,
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn message_box(text: &str, title: &str, flags: u32) -> i32 {
    let text = wide(text);
    let title = wide(title);
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            flags | MB_SETFOREGROUND,
        )
    }
}

fn main() {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let silent = args.iter().any(|arg| {
        arg.eq_ignore_ascii_case("/S") || arg.eq_ignore_ascii_case("--silent")
    });
    let invocation = match parse_args(&args) {
        Ok(invocation) => invocation,
        Err(error) => {
            if !silent {
                message_box(
                    &format!("Duck Media could not be installed.\n\n{error}"),
                    "Duck Media Setup",
                    MB_ICONERROR,
                );
            }
            std::process::exit(1);
        }
    };
    if let Err(error) = run(&invocation) {
        if !invocation.silent {
            message_box(
                &format!("Duck Media could not be installed.\n\n{error}"),
                "Duck Media Setup",
                MB_ICONERROR,
            );
        }
        std::process::exit(1);
    }
}

fn parse_args(args: &[String]) -> Result<Invocation, String> {
    let mut silent = false;
    let mut install_raw: Option<String> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg.eq_ignore_ascii_case("/S") || arg.eq_ignore_ascii_case("--silent") {
            silent = true;
        } else if let Some(value) = strip_prefix_ci(arg, "/D=")
            .or_else(|| strip_prefix_ci(arg, "/DIR="))
            .or_else(|| strip_prefix_ci(arg, "--install-dir="))
        {
            install_raw = Some(value.to_owned());
        } else if arg.eq_ignore_ascii_case("/D")
            || arg.eq_ignore_ascii_case("/DIR")
            || arg.eq_ignore_ascii_case("--install-dir")
        {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "The install folder option is missing a path.".to_owned())?;
            install_raw = Some(value.clone());
        }
        index += 1;
    }
    let install_dir = match install_raw {
        Some(raw) => Some(normalize_install_path(&raw)?),
        None => None,
    };
    Ok(Invocation {
        silent,
        install_dir,
    })
}

fn strip_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

fn run(invocation: &Invocation) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let bytes = fs::read(&exe).map_err(|error| format!("Could not read setup file: {error}"))?;
    let payload = parse_payload(&bytes)?;
    let default_dir = install_directory().ok_or("LOCALAPPDATA is not available.")?;
    let initial_dir = invocation
        .install_dir
        .clone()
        .unwrap_or(default_dir);

    let choices = if invocation.silent {
        SetupChoices {
            install_dir: initial_dir,
            register: true,
            open_default_apps: false,
        }
    } else {
        let Some(choices) = prompt_setup(&initial_dir) else {
            return Ok(());
        };
        choices
    };
    let install_dir = choices.install_dir.clone();
    if install_dir.exists() && !install_dir.is_dir() {
        return Err(format!(
            "The installation path is not a folder:\n{}",
            install_dir.display()
        ));
    }

    fs::create_dir_all(&install_dir)
        .map_err(|error| format!("Could not create {}: {error}", install_dir.display()))?;

    let progress = if invocation.silent {
        None
    } else {
        Progress::new("Duck Media Setup", "Installing Duck Media…")
    };
    let total_compressed: u64 = payload.entries.iter().map(|entry| entry.compressed_size).sum();
    let mut done: u64 = 0;
    let mut installed_bytes: u64 = 0;

    for (index, entry) in payload.entries.iter().enumerate() {
        if let Some(progress) = &progress {
            let fraction = if total_compressed > 0 {
                done as f32 / total_compressed as f32
            } else {
                0.0
            };
            progress.update(fraction, &format!("Installing Duck Media…  {}", entry.path));
        }
        let relative = Path::new(&entry.path);
        if !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err(format!("Invalid path in setup payload: {}", entry.path));
        }
        let target = install_dir.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
        }
        let start = payload.blob_offset + entry.offset as usize;
        let end = start + entry.compressed_size as usize;
        if end > payload.bytes.len() {
            return Err("The setup payload is incomplete.".to_owned());
        }
        let mut decoder = ZlibDecoder::new(&payload.bytes[start..end]);
        let file = File::create(&target).map_err(|error| {
            format!(
                "Could not write {}: {error}\n\nIf Duck Media is currently open, close it and run setup again.",
                target.display()
            )
        })?;
        let mut writer = BufWriter::new(file);
        let written = io::copy(&mut decoder, &mut writer)
            .map_err(|error| format!("Could not extract {}: {error}", entry.path))?;
        writer
            .flush()
            .map_err(|error| format!("Could not finish writing {}: {error}", entry.path))?;
        if written != entry.size {
            return Err(format!("Extracted size mismatch for {}", entry.path));
        }
        installed_bytes += written;
        done += entry.compressed_size;
        if index + 1 == payload.entries.len()
            && let Some(progress) = &progress
        {
            progress.update(1.0, "Finishing installation…");
        }
    }

    // Older packages shipped this exact batch launcher. New shortcuts point to
    // the executable directly; remove only the recognized legacy launcher.
    let legacy_launcher = install_dir.join("Duck Image.cmd");
    if let Ok(contents) = fs::read_to_string(&legacy_launcher)
        && contents.replace("\r\n", "\n").trim() == "@echo off\nsetlocal\nstart \"\" \"%~dp0duck-image.exe\" %*"
    {
        let _ = fs::remove_file(legacy_launcher);
    }

    let script = setup_script(&install_dir, installed_bytes);
    run_powershell(&script).map_err(|error| {
        format!("Duck Media files were copied, but shortcuts could not be created:\n{error}")
    })?;

    let mut registration_error = None;
    if choices.register {
        if let Err(error) = register_file_types(&install_dir) {
            if invocation.silent {
                return Err(format!(
                    "Duck Media files were installed, but file types could not be registered:\n{error}"
                ));
            }
            registration_error = Some(error);
        }
    }

    drop(progress);
    if invocation.silent {
        return Ok(());
    }

    let mut installed_message = format!(
        "Duck Media {VERSION} is installed.\n\n{}",
        install_dir.display()
    );
    if let Some(error) = &registration_error {
        installed_message.push_str(&format!(
            "\n\nFile-type registration could not be completed:\n{error}"
        ));
    }
    installed_message.push_str("\n\nLaunch Duck Media now?");
    if message_box(
        &installed_message,
        "Duck Media Setup",
        MB_YESNO | MB_ICONINFORMATION,
    ) == IDYES
    {
        let app = install_dir.join("duck-media.exe");
        Command::new(&app)
            .current_dir(&install_dir)
            .spawn()
            .map_err(|error| format!("Could not launch {}: {error}", app.display()))?;
    }

    if choices.register
        && choices.open_default_apps
        && registration_error.is_none()
        && let Err(error) = open_default_apps_settings()
    {
        message_box(
            &format!(
                "Duck Media is registered, but Windows Default Apps could not be opened:\n{error}\n\nOpen Settings > Apps > Default apps to choose Duck Media."
            ),
            "Duck Media Setup",
            MB_OK | MB_ICONINFORMATION,
        );
    }
    Ok(())
}

fn install_directory() -> Option<PathBuf> {
    for name in ["Duck Media", "Duck Image"] {
        if let Some(installed) = registered_install_directory(name) {
            return Some(installed);
        }
    }
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join("Programs").join("Duck Media"))
}

fn registered_install_directory(name: &str) -> Option<PathBuf> {
    let key = wide(&format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{name}"));
    let value = wide("InstallLocation");
    let mut path = vec![0u16; 32_768];
    let mut bytes = (path.len() * size_of::<u16>()) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            path.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if result == 0 && let Some(end) = path.iter().position(|&unit| unit == 0) {
        let installed = PathBuf::from(OsString::from_wide(&path[..end]));
        if installed.is_absolute()
            && (installed.join("duck-media.exe").is_file() || installed.join("duck-image.exe").is_file())
        {
            return Some(installed);
        }
    }
    None
}

fn expand_environment_variables(text: &str) -> Result<String, String> {
    let mut expanded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        expanded.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            expanded.push('%');
            rest = after;
            continue;
        };
        if end == 0 {
            expanded.push('%');
            rest = after;
            continue;
        }
        let name = &after[..end];
        let value = std::env::var_os(name)
            .ok_or_else(|| format!("The environment variable %{name}% is not defined."))?;
        expanded.push_str(&value.to_string_lossy());
        rest = &after[end + 1..];
    }
    expanded.push_str(rest);
    Ok(expanded)
}

fn normalize_install_path(input: &str) -> Result<PathBuf, String> {
    let trimmed = input.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err("Choose an installation folder.".to_owned());
    }
    let expanded = expand_environment_variables(trimmed)?;
    let expanded = expanded.trim().trim_matches('"').trim();
    let path = PathBuf::from(expanded);
    if !path.is_absolute() {
        return Err(
            "Enter a full installation path, for example D:\\Apps\\Duck Media.".to_owned(),
        );
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("The installation path cannot contain '..'.".to_owned());
    }
    let mut normalized = PathBuf::new();
    let mut has_folder = false;
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(_) => {
                has_folder = true;
                normalized.push(component.as_os_str());
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if !has_folder {
        return Err("Choose a folder on a drive, not the drive root.".to_owned());
    }
    if normalized.as_os_str().to_string_lossy().contains('"') {
        return Err("The installation path cannot contain a quote character.".to_owned());
    }
    Ok(normalized)
}

fn parse_payload(bytes: &[u8]) -> Result<Payload<'_>, String> {
    if bytes.len() < FOOTER_LEN {
        return Err("Setup file is incomplete.".to_owned());
    }
    let footer = &bytes[bytes.len() - FOOTER_LEN..];
    if &footer[..8] != FOOTER_MAGIC {
        return Err("Setup payload was not found in this file.".to_owned());
    }
    let read_u64 = |offset: usize| -> u64 {
        u64::from_le_bytes(footer[offset..offset + 8].try_into().unwrap())
    };
    let blob_offset = read_u64(8) as usize;
    let index_offset = read_u64(16) as usize;
    let index_len = read_u64(24) as usize;
    let index_end = index_offset
        .checked_add(index_len)
        .filter(|end| *end <= bytes.len() - FOOTER_LEN)
        .ok_or_else(|| "Setup index is out of range.".to_owned())?;
    if blob_offset > index_offset {
        return Err("Setup payload offsets are invalid.".to_owned());
    }
    let index = &bytes[index_offset..index_end];
    if index.len() < 4 {
        return Err("Setup index is truncated.".to_owned());
    }
    let count = u32::from_le_bytes(index[..4].try_into().unwrap()) as usize;
    let mut cursor = 4usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if cursor + 2 > index.len() {
            return Err("Setup index is truncated.".to_owned());
        }
        let path_len = u16::from_le_bytes(index[cursor..cursor + 2].try_into().unwrap()) as usize;
        cursor += 2;
        if cursor + path_len + 24 > index.len() {
            return Err("Setup index is truncated.".to_owned());
        }
        let path = String::from_utf8(index[cursor..cursor + path_len].to_vec())
            .map_err(|_| "Setup index contains an invalid path.".to_owned())?;
        cursor += path_len;
        let size = u64::from_le_bytes(index[cursor..cursor + 8].try_into().unwrap());
        cursor += 8;
        let offset = u64::from_le_bytes(index[cursor..cursor + 8].try_into().unwrap());
        cursor += 8;
        let compressed_size = u64::from_le_bytes(index[cursor..cursor + 8].try_into().unwrap());
        cursor += 8;
        let start = blob_offset
            .checked_add(offset as usize)
            .ok_or_else(|| "Setup entry offset overflow.".to_owned())?;
        let end = start
            .checked_add(compressed_size as usize)
            .ok_or_else(|| "Setup entry size overflow.".to_owned())?;
        if end > index_offset {
            return Err("Setup entry is out of range.".to_owned());
        }
        entries.push(Entry {
            path,
            size,
            offset,
            compressed_size,
        });
    }
    if cursor != index.len() {
        return Err("Setup index has trailing data.".to_owned());
    }
    if entries.is_empty() {
        return Err("Setup payload is empty.".to_owned());
    }
    Ok(Payload {
        bytes,
        blob_offset,
        entries,
    })
}

fn ps_quote(text: &str) -> String {
    text.replace('\'', "''")
}

fn setup_script(install_dir: &Path, installed_bytes: u64) -> String {
    let install = ps_quote(&install_dir.display().to_string());
    let size_kb = installed_bytes.div_ceil(1024).max(1);
    format!(
        r#"$install = '{install}'
$exe = Join-Path $install 'duck-media.exe'
$ico = Join-Path $install 'duck-media.ico'
$uninstaller = Join-Path $install 'unins000.exe'
$ws = New-Object -ComObject WScript.Shell
$desktop = [Environment]::GetFolderPath('Desktop')
$programs = [Environment]::GetFolderPath('Programs')
foreach ($dir in @($desktop, $programs)) {{
    if (-not $dir -or -not (Test-Path -LiteralPath $dir)) {{ continue }}
    $shortcut = $ws.CreateShortcut((Join-Path $dir 'Duck Media.lnk'))
    $shortcut.TargetPath = $exe
    $shortcut.WorkingDirectory = $install
    $shortcut.IconLocation = ($ico + ',0')
    $shortcut.Description = 'Open photos, GIFs, and videos'
    $shortcut.Save()
    $legacyPath = Join-Path $dir 'Duck Image.lnk'
    if (Test-Path -LiteralPath $legacyPath -PathType Leaf) {{
        $legacyTarget = $ws.CreateShortcut($legacyPath).TargetPath
        if ($legacyTarget -in @($exe, (Join-Path $install 'duck-image.exe'), (Join-Path $install 'Duck Image.cmd'))) {{
            Remove-Item -LiteralPath $legacyPath -Force -ErrorAction SilentlyContinue
        }}
    }}
}}
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Duck Media'
New-Item -Path $key -Force | Out-Null
New-ItemProperty -Path $key -Name DisplayName -Value 'Duck Media' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $key -Name DisplayVersion -Value '{version}' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $key -Name Publisher -Value 'Duck Media' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $key -Name InstallLocation -Value $install -PropertyType String -Force | Out-Null
New-ItemProperty -Path $key -Name DisplayIcon -Value ($ico + ',0') -PropertyType String -Force | Out-Null
New-ItemProperty -Path $key -Name UninstallString -Value ('"' + $uninstaller + '"') -PropertyType String -Force | Out-Null
New-ItemProperty -Path $key -Name QuietUninstallString -Value ('"' + $uninstaller + '" /S') -PropertyType String -Force | Out-Null
New-ItemProperty -Path $key -Name NoModify -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $key -Name NoRepair -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $key -Name EstimatedSize -Value {size_kb} -PropertyType DWord -Force | Out-Null
$legacyKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Duck Image'
if (Test-Path -LiteralPath $legacyKey) {{
    $legacyUninstall = Get-Item -LiteralPath $legacyKey
    if ($legacyUninstall.GetValue('InstallLocation') -eq $install) {{
        Remove-Item -LiteralPath $legacyKey -Recurse -Force
    }}
}}
"#,
        version = VERSION,
    )
}

fn register_file_types(install_dir: &Path) -> Result<(), String> {
    let script = install_dir.join("tools").join("register-file-types.ps1");
    if !script.is_file() {
        return Err(format!(
            "The registration helper was not found at {}",
            script.display()
        ));
    }
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NoLogo",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script)
        .arg("-Register")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| format!("Could not start PowerShell: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let details = if !stderr.is_empty() { stderr } else { stdout };
        return Err(if details.is_empty() {
            format!("PowerShell exited with {}", output.status)
        } else {
            details
        });
    }
    Ok(())
}

fn open_default_apps_settings() -> Result<(), String> {
    let operation = wide("open");
    let target = wide("ms-settings:defaultapps");
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    let code = result as isize;
    if code <= 32 {
        Err(format!("ShellExecuteW failed with code {code}"))
    } else {
        Ok(())
    }
}

fn run_powershell(script: &str) -> Result<(), String> {
    let command = format!(
        r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {{
{script}
}} catch {{
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}}
exit 0
"#
    );
    let encoded = powershell::encode_command(&command);
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NoLogo",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| format!("Could not start PowerShell: {error}"))?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(if details.is_empty() {
            format!("PowerShell exited with {}", output.status)
        } else {
            details
        });
    }
    Ok(())
}

fn load_window_icon(instance: *mut c_void) -> *mut c_void {
    unsafe {
        let icon = LoadIconW(instance, 1 as *const u16);
        if !icon.is_null() {
            icon
        } else {
            LoadIconW(std::ptr::null_mut(), IDI_APPLICATION)
        }
    }
}

unsafe fn create_control(
    parent: HWND,
    instance: *mut c_void,
    class: &[u16],
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    id: i32,
    font: *mut c_void,
) -> HWND {
    let text_w = wide(text);
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            text_w.as_ptr(),
            style,
            x,
            y,
            width,
            height,
            parent,
            id as usize as *mut c_void,
            instance,
            std::ptr::null(),
        );
        if !hwnd.is_null() && !font.is_null() {
            SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
        }
        hwnd
    }
}

unsafe fn control_text(parent: HWND, id: i32) -> String {
    unsafe {
        let control = GetDlgItem(parent, id);
        if control.is_null() {
            return String::new();
        }
        let length = GetWindowTextLengthW(control).max(0) as usize;
        let mut buffer = vec![0u16; length + 1];
        let copied = GetWindowTextW(control, buffer.as_mut_ptr(), buffer.len() as i32).max(0)
            as usize;
        String::from_utf16_lossy(&buffer[..copied])
    }
}

unsafe fn set_control_text(parent: HWND, id: i32, text: &str) {
    unsafe {
        let control = GetDlgItem(parent, id);
        if control.is_null() {
            return;
        }
        let text = wide(text);
        SetWindowTextW(control, text.as_ptr());
    }
}

unsafe fn checkbox_checked(parent: HWND, id: i32) -> bool {
    unsafe {
        let control = GetDlgItem(parent, id);
        if control.is_null() {
            return false;
        }
        SendMessageW(control, BM_GETCHECK, 0, 0) == BST_CHECKED as isize
    }
}

unsafe extern "system" fn browse_callback(
    hwnd: HWND,
    message: u32,
    _lparam: LPARAM,
    data: LPARAM,
) -> i32 {
    if message == BFFM_INITIALIZED {
        unsafe {
            SendMessageW(hwnd, BFFM_SETSELECTIONW, 1, data);
        }
    }
    0
}

fn pick_folder(owner: HWND, current: &str) -> Option<String> {
    let mut current_path = PathBuf::from(normalize_install_path(current).ok()?);
    while !current_path.is_dir() {
        if !current_path.pop() {
            current_path = PathBuf::new();
            break;
        }
    }
    let current_text = current_path.to_string_lossy().into_owned();
    let current_w = wide(&current_text);
    let title_w = wide("Select the Duck Media installation folder");
    let mut display = [0u16; 260];
    let mut browse: BROWSEINFOW = unsafe { std::mem::zeroed() };
    browse.hwndOwner = owner;
    browse.pszDisplayName = display.as_mut_ptr();
    browse.lpszTitle = title_w.as_ptr();
    browse.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX;
    browse.lpfn = Some(browse_callback);
    browse.lParam = if current_text.is_empty() {
        0
    } else {
        current_w.as_ptr() as isize
    };

    let initialized = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    let pidl = unsafe { SHBrowseForFolderW(&browse) };
    let result = if pidl.is_null() {
        None
    } else {
        let mut path = [0u16; 32768];
        let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) };
        unsafe {
            ILFree(pidl);
        }
        if ok != 0 {
            let len = path.iter().position(|&unit| unit == 0).unwrap_or(path.len());
            Some(String::from_utf16_lossy(&path[..len]))
        } else {
            None
        }
    };
    if initialized >= 0 {
        unsafe {
            CoUninitialize();
        }
    }
    result
}

unsafe extern "system" fn setup_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut SetupDialogState;
            if code == BN_CLICKED {
                match id {
                    CTRL_BROWSE => {
                        let current = unsafe { control_text(hwnd, CTRL_PATH_EDIT) };
                        if let Some(folder) = pick_folder(hwnd, &current) {
                            unsafe {
                                set_control_text(hwnd, CTRL_PATH_EDIT, &folder);
                                SetFocus(GetDlgItem(hwnd, CTRL_PATH_EDIT));
                            }
                        }
                    }
                    CTRL_REGISTER => {
                        if !pointer.is_null() {
                            let register = unsafe { checkbox_checked(hwnd, CTRL_REGISTER) };
                            unsafe {
                                let defaults = GetDlgItem(hwnd, CTRL_OPEN_DEFAULTS);
                                if !defaults.is_null() {
                                    EnableWindow(defaults, register as i32);
                                }
                            }
                        }
                    }
                    IDOK => {
                        let raw_path = unsafe { control_text(hwnd, CTRL_PATH_EDIT) };
                        match normalize_install_path(&raw_path) {
                            Ok(install_dir) => {
                                let register =
                                    unsafe { checkbox_checked(hwnd, CTRL_REGISTER) };
                                let open_default_apps = register
                                    && unsafe { checkbox_checked(hwnd, CTRL_OPEN_DEFAULTS) };
                                if !pointer.is_null() {
                                    unsafe {
                                        (*pointer).result = Some(SetupChoices {
                                            install_dir,
                                            register,
                                            open_default_apps,
                                        });
                                    }
                                }
                                unsafe {
                                    DestroyWindow(hwnd);
                                }
                            }
                            Err(error) => {
                                let text = wide(&error);
                                let title = wide("Duck Media Setup");
                                unsafe {
                                    MessageBoxW(
                                        hwnd,
                                        text.as_ptr(),
                                        title.as_ptr(),
                                        MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
                                    );
                                    SetFocus(GetDlgItem(hwnd, CTRL_PATH_EDIT));
                                }
                            }
                        }
                    }
                    IDCANCEL => unsafe {
                        DestroyWindow(hwnd);
                    },
                    _ => {}
                }
            }
            0
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn prompt_setup(initial_dir: &Path) -> Option<SetupChoices> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class_name = wide(SETUP_WINDOW_CLASS);
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(setup_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: load_window_icon(instance),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_WINDOW + 1) as usize as *mut c_void,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&class);

        let width = 580;
        let height = 370;
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let title = wide(&format!("Duck Media {VERSION} Setup"));
        let hwnd = CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU,
            (screen_w - width) / 2,
            (screen_h - height) / 2,
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }

        let font = GetStockObject(DEFAULT_GUI_FONT);
        let static_class = wide("STATIC");
        let edit_class = wide("EDIT");
        let button_class = wide("BUTTON");
        let left = 18;
        let content_width = width - 36;
        let static_style = WS_CHILD | WS_VISIBLE | SS_NOPREFIX_STYLE;
        let mut controls = Vec::new();
        controls.push(create_control(
            hwnd,
            instance,
            &static_class,
            &format!("Install Duck Media {VERSION}"),
            static_style,
            left,
            18,
            content_width,
            26,
            0,
            font,
        ));
        controls.push(create_control(
            hwnd,
            instance,
            &static_class,
            "Choose where Duck Media will be installed for this Windows account.",
            static_style,
            left,
            46,
            content_width,
            22,
            0,
            font,
        ));
        controls.push(create_control(
            hwnd,
            instance,
            &static_class,
            "Installation folder:",
            static_style,
            left,
            84,
            content_width,
            20,
            0,
            font,
        ));
        let edit = create_control(
            hwnd,
            instance,
            &edit_class,
            &initial_dir.to_string_lossy(),
            WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            left,
            106,
            426,
            24,
            CTRL_PATH_EDIT,
            font,
        );
        controls.push(edit);
        controls.push(create_control(
            hwnd,
            instance,
            &button_class,
            "Browse...",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
            left + 436,
            106,
            108,
            24,
            CTRL_BROWSE,
            font,
        ));
        controls.push(create_control(
            hwnd,
            instance,
            &static_class,
            "Desktop and Start Menu shortcuts will be created. Administrator rights are not required.",
            static_style,
            left,
            140,
            content_width,
            20,
            0,
            font,
        ));
        let register = create_control(
            hwnd,
            instance,
            &button_class,
            "Register Duck Media for supported images, GIFs and videos",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            left,
            178,
            content_width,
            24,
            CTRL_REGISTER,
            font,
        );
        controls.push(register);
        SendMessageW(register, BM_SETCHECK, BST_CHECKED as usize, 0);
        controls.push(create_control(
            hwnd,
            instance,
            &static_class,
            "Adds Duck Media to Open With and Windows Default Apps.",
            static_style,
            left + 22,
            204,
            content_width - 22,
            20,
            0,
            font,
        ));
        let open_defaults = create_control(
            hwnd,
            instance,
            &button_class,
            "Open Windows Default Apps after installation",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            left,
            234,
            content_width,
            24,
            CTRL_OPEN_DEFAULTS,
            font,
        );
        controls.push(open_defaults);
        SendMessageW(open_defaults, BM_SETCHECK, BST_CHECKED as usize, 0);
        controls.push(create_control(
            hwnd,
            instance,
            &static_class,
            "Windows asks you to confirm Duck Media as the default for each file type.",
            static_style,
            left + 22,
            260,
            content_width - 22,
            20,
            0,
            font,
        ));
        controls.push(create_control(
            hwnd,
            instance,
            &button_class,
            "Install",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
            left + 354,
            304,
            100,
            28,
            IDOK,
            font,
        ));
        controls.push(create_control(
            hwnd,
            instance,
            &button_class,
            "Cancel",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
            left + 462,
            304,
            82,
            28,
            IDCANCEL,
            font,
        ));
        if controls.iter().any(|control| control.is_null()) {
            DestroyWindow(hwnd);
            return None;
        }

        let mut state = SetupDialogState { result: None };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut state as *mut SetupDialogState as isize);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetForegroundWindow(hwnd);
        SetFocus(edit);

        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        state.result
    }
}

unsafe extern "system" fn progress_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => 0,
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

struct Progress {
    hwnd: HWND,
    bar: HWND,
    label: HWND,
}

impl Progress {
    fn new(title: &str, text: &str) -> Option<Self> {
        unsafe {
            let controls = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_PROGRESS_CLASS,
            };
            InitCommonControlsEx(&controls);

            let instance = GetModuleHandleW(std::ptr::null());
            let class_name = wide(PROGRESS_WINDOW_CLASS);
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(progress_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: load_window_icon(instance),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_WINDOW + 1) as usize as *mut c_void,
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&class);

            let width = 470;
            let height = 150;
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let title_w = wide(title);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title_w.as_ptr(),
                WS_CAPTION | WS_SYSMENU,
                (screen_w - width) / 2,
                (screen_h - height) / 2,
                width,
                height,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return None;
            }
            PROGRESS_WINDOW.store(hwnd as isize as i32, Ordering::Relaxed);

            let font = GetStockObject(DEFAULT_GUI_FONT);
            let static_class = wide("STATIC");
            let text_w = wide(text);
            let label = CreateWindowExW(
                0,
                static_class.as_ptr(),
                text_w.as_ptr(),
                WS_CHILD | WS_VISIBLE,
                18,
                16,
                width - 36,
                24,
                hwnd,
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if !label.is_null() && !font.is_null() {
                SendMessageW(label, WM_SETFONT, font as usize, 1);
            }
            let progress_class = wide("msctls_progress32");
            let bar = CreateWindowExW(
                0,
                progress_class.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE,
                18,
                56,
                width - 36,
                24,
                hwnd,
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if label.is_null() || bar.is_null() {
                DestroyWindow(hwnd);
                return None;
            }
            SendMessageW(bar, PBM_SETRANGE32, 0, 1000);
            SendMessageW(bar, PBM_SETPOS, 0, 0);

            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            Self::pump();
            Some(Self { hwnd, bar, label })
        }
    }

    fn update(&self, fraction: f32, text: &str) {
        let fraction = fraction.clamp(0.0, 1.0);
        let text: String = if text.chars().count() > 58 {
            let mut short: String = text.chars().take(55).collect();
            short.push_str("...");
            short
        } else {
            text.to_owned()
        };
        unsafe {
            let wide_text = wide(&text);
            SetWindowTextW(self.label, wide_text.as_ptr());
            SendMessageW(
                self.bar,
                PBM_SETPOS,
                (fraction * 1000.0).round() as usize,
                0,
            );
        }
        Self::pump();
    }

    fn pump() {
        unsafe {
            let mut message = std::mem::zeroed();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
        Self::pump();
        PROGRESS_WINDOW.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_install_paths() {
        assert_eq!(
            normalize_install_path("  \"D:\\Apps\\Duck Media\\\" ").unwrap(),
            PathBuf::from(r"D:\Apps\Duck Media")
        );
        assert_eq!(
            normalize_install_path("D:\\Apps\\.\\Duck Media").unwrap(),
            PathBuf::from(r"D:\Apps\Duck Media")
        );
    }

    #[test]
    fn rejects_unsafe_install_paths() {
        assert!(normalize_install_path("  ").is_err());
        assert!(normalize_install_path("relative\\Duck Media").is_err());
        assert!(normalize_install_path("C:\\").is_err());
        assert!(normalize_install_path("D:\\Apps\\..\\Windows").is_err());
        assert!(normalize_install_path("%DUCK_MEDIA_MISSING_VAR%\\Duck Media").is_err());
    }

    #[test]
    fn parses_setup_options() {
        let args = vec![
            "/S".to_owned(),
            "/D=D:\\Apps\\Duck Media".to_owned(),
        ];
        let invocation = parse_args(&args).unwrap();
        assert!(invocation.silent);
        assert_eq!(
            invocation.install_dir,
            Some(PathBuf::from(r"D:\Apps\Duck Media"))
        );

        let args = vec![
            "--install-dir".to_owned(),
            "D:\\Duck Media".to_owned(),
        ];
        let invocation = parse_args(&args).unwrap();
        assert!(!invocation.silent);
        assert_eq!(
            invocation.install_dir,
            Some(PathBuf::from(r"D:\Duck Media"))
        );
    }

    #[test]
    fn setup_script_quotes_apostrophes_and_uses_chosen_folder() {
        let script = setup_script(Path::new(r"D:\Apps\Duck's Image"), 2048);
        assert!(script.contains(r"$install = 'D:\Apps\Duck''s Image'"));
        assert!(script.contains("InstallLocation -Value $install"));
        assert!(script.contains("Join-Path $install 'duck-media.exe'"));
    }

    #[test]
    fn setup_powershell_distinguishes_optional_lookups_from_failures() {
        let missing = r#"
$path = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$item = Get-Item -LiteralPath $path -ErrorAction SilentlyContinue
if ($item) { throw 'Expected missing item' }
"#;
        run_powershell(missing).unwrap();
        assert_eq!(
            run_powershell("throw 'Shortcut setup failed'").unwrap_err(),
            "Shortcut setup failed"
        );
    }
}
