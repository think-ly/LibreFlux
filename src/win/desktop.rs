//! Windows integration: a Start menu shortcut, an entry in Installed apps,
//! and starting at sign-in (the per-user `Run` registry key)

use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;

use super::{reg_delete, reg_set_string, reg_string};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\LibreFlux";
const VALUE: &str = "LibreFlux";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Where an update has put this copy (Windows keeps reporting the path it
/// was started from)
static MOVED_TO: OnceLock<PathBuf> = OnceLock::new();

pub fn moved_to(path: &Path) {
    let _ = MOVED_TO.set(path.to_path_buf());
}

pub fn self_path() -> PathBuf {
    MOVED_TO
        .get()
        .cloned()
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("LibreFlux.exe"))
}

/// Where `install` puts LibreFlux
pub fn install_dir() -> io::Result<PathBuf> {
    dirs::data_local_dir()
        .map(|d| d.join("Programs").join("LibreFlux"))
        .ok_or_else(|| io::Error::other("no local app data folder"))
}

fn shortcut_path() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join(r"Microsoft\Windows\Start Menu\Programs\LibreFlux.lnk"))
}

fn quoted(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

pub fn autostart_enabled() -> bool {
    reg_string(HKEY_CURRENT_USER, RUN_KEY, VALUE).is_some()
}

pub fn set_autostart(on: bool) -> io::Result<()> {
    if on {
        let command = format!("{} run", quoted(&self_path()));
        reg_set_string(HKEY_CURRENT_USER, RUN_KEY, VALUE, &command)
    } else {
        reg_delete(HKEY_CURRENT_USER, RUN_KEY, VALUE)
    }
}

/// After an update, set up again whatever was set up before, for this copy
pub fn set_up_again() -> io::Result<()> {
    if autostart_enabled() {
        set_autostart(false)?;
        set_autostart(true)?;
    }
    // The shortcut and the rest of the entry in Installed apps still apply
    let installed = reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, "InstallLocation");
    if installed.is_some_and(|dir| self_path().starts_with(dir)) {
        reg_set_string(
            HKEY_CURRENT_USER,
            UNINSTALL_KEY,
            "DisplayVersion",
            env!("CARGO_PKG_VERSION"),
        )?;
    }
    Ok(())
}

fn powershell(script: &str) -> io::Result<()> {
    let status = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("PowerShell couldn't create the shortcut"))
    }
}

/// Copy LibreFlux into the user's programs folder, add it to the Start menu
/// and Installed apps, and start it at sign-in
pub fn install() -> io::Result<()> {
    let dir = install_dir()?;
    fs::create_dir_all(&dir)?;
    let exe = dir.join("LibreFlux.exe");
    let current = self_path();
    if fs::canonicalize(&current).ok() != fs::canonicalize(&exe).ok() {
        // A running copy there would block the overwrite
        let _ = crate::gui::request_quit();
        std::thread::sleep(std::time::Duration::from_millis(800));
        fs::copy(&current, &exe)?;
    }

    if let Some(link) = shortcut_path() {
        let ps = |s: &Path| s.display().to_string().replace('\'', "''");
        powershell(&format!(
            "$s = (New-Object -ComObject WScript.Shell).CreateShortcut('{}'); \
             $s.TargetPath = '{}'; $s.IconLocation = '{},0'; \
             $s.Description = 'Warm up your screen in the evening'; $s.Save()",
            ps(&link),
            ps(&exe),
            ps(&exe)
        ))?;
    }

    let set =
        |name: &str, value: &str| reg_set_string(HKEY_CURRENT_USER, UNINSTALL_KEY, name, value);
    set("DisplayName", "LibreFlux")?;
    set("DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    set("Publisher", "think-ly")?;
    set("DisplayIcon", &exe.display().to_string())?;
    set("InstallLocation", &dir.display().to_string())?;
    set("UninstallString", &format!("{} uninstall", quoted(&exe)))?;

    let command = format!("{} run", quoted(&exe));
    reg_set_string(HKEY_CURRENT_USER, RUN_KEY, VALUE, &command)?;

    // Start the installed copy
    Command::new(&exe).arg("run").creation_flags(0x8).spawn()?;
    Ok(())
}

/// Undo `install`: stop LibreFlux and remove its shortcut, registry entries
/// and program folder (settings are kept)
pub fn uninstall() -> io::Result<()> {
    let _ = crate::gui::request_quit();
    reg_delete(HKEY_CURRENT_USER, RUN_KEY, VALUE)?;
    let _ = Command::new("reg.exe")
        .args(["delete", &format!(r"HKCU\{UNINSTALL_KEY}"), "/f"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    if let Some(link) = shortcut_path() {
        let _ = fs::remove_file(link);
    }
    let dir = install_dir()?;
    if dir.exists() {
        std::thread::sleep(std::time::Duration::from_millis(800));
        if fs::remove_dir_all(&dir).is_err() {
            // Probably running from there (Installed apps runs the installed
            // copy): delete it once this process has exited
            Command::new("cmd.exe")
                .args(["/C", "ping -n 3 127.0.0.1 >NUL & rmdir /S /Q"])
                .arg(&dir)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
        }
    }
    Ok(())
}
