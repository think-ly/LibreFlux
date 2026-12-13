//! Desktop integration: the app-launcher entry, its icon, and starting at
//! login; these follow the freedesktop.org standards, so they work the same
//! on GNOME, KDE Plasma and other desktops

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::APP_ID;

const ICON_SVG: &str = include_str!("../assets/io.github.think_ly.LibreFlux.svg");

/// How LibreFlux was installed; decides what desktop entries point at and
/// how starting at login works
#[derive(Clone, Debug, PartialEq)]
pub enum Packaging {
    AppImage(PathBuf),
    Flatpak,
    Snap,
    /// A Nix package: its path changes with every update
    Nix,
    Plain(PathBuf),
}

pub fn packaging() -> Packaging {
    if let Some(p) = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.exists())
    {
        return Packaging::AppImage(p);
    }
    if std::env::var_os("FLATPAK_ID").is_some() {
        return Packaging::Flatpak;
    }
    if std::env::var_os("SNAP").is_some() {
        return Packaging::Snap;
    }
    match std::env::current_exe() {
        Ok(p) if p.starts_with("/nix/store") => Packaging::Nix,
        Ok(p) => Packaging::Plain(p),
        Err(_) => Packaging::Plain(PathBuf::from("libreflux")),
    }
}

/// Inside Flatpak or Snap the store owns the launcher entry and icon
pub fn sandboxed() -> bool {
    matches!(packaging(), Packaging::Flatpak | Packaging::Snap)
}

/// The command desktop entries run; Nix and Snap paths change on every
/// update, so those use `libreflux` from `PATH`
fn exec_command() -> String {
    match packaging() {
        Packaging::AppImage(p) | Packaging::Plain(p) => exec_quote(&p.to_string_lossy()),
        Packaging::Flatpak | Packaging::Snap | Packaging::Nix => "libreflux".into(),
    }
}

/// The program to run for LibreFlux; inside an AppImage this is the
/// `.AppImage` file itself, not the temporary mount it runs from (which
/// disappears when the process that mounted it exits)
pub fn self_path() -> PathBuf {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("libreflux"))
}

/// An AppImage stays mounted for as long as any process has the pipe it
/// hands to the program; keep that from the processes LibreFlux starts (which
/// have mounts of their own), or an updated copy would hold on to the old one
pub fn keep_mount_to_self() {
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    if std::env::var_os("APPIMAGE").is_none() {
        return;
    }
    let open = fs::read_dir("/proc/self/fd").into_iter().flatten();
    for fd in open.filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok()) {
        if fd > 2 {
            // SAFETY: only sets a flag, and fails harmlessly on a closed one
            unsafe { fcntl(fd, F_SETFD, FD_CLOEXEC) };
        }
    }
}

/// An update has put this copy (an AppImage) at `path`
pub fn moved_to(path: &Path) {
    // SAFETY: only `update::upgrade` calls this, which has a single thread
    unsafe { std::env::set_var("APPIMAGE", path) };
}

fn applications_file() -> Option<PathBuf> {
    Some(
        dirs::data_dir()?
            .join("applications")
            .join(format!("{APP_ID}.desktop")),
    )
}

fn autostart_file() -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("autostart")
            .join(format!("{APP_ID}.desktop")),
    )
}

fn icon_file() -> Option<PathBuf> {
    Some(
        dirs::data_dir()?
            .join("icons/hicolor/scalable/apps")
            .join(format!("{APP_ID}.svg")),
    )
}

fn exec_quote(path: &str) -> String {
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
    {
        path.to_string()
    } else {
        let escaped: String = path
            .chars()
            .flat_map(|c| match c {
                '"' | '`' | '$' | '\\' => vec!['\\', c],
                c => vec![c],
            })
            .collect();
        format!("\"{escaped}\"")
    }
}

/// A desktop entry for opening the window (the launcher) or for starting
/// the background service at login (autostart)
fn entry(autostart: bool) -> String {
    let exe = exec_command();
    if autostart {
        format!(
            "[Desktop Entry]\nType=Application\nName=LibreFlux\n\
             Comment=Screen colour scheduler (tray)\nExec={exe} run\nIcon={APP_ID}\n\
             NoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
        )
    } else {
        format!(
            "[Desktop Entry]\nType=Application\nName=LibreFlux\n\
             GenericName=Screen Colour Scheduler\n\
             Comment=Warm up your screen in the evening, f.lux style\n\
             Exec={exe} settings\nIcon={APP_ID}\nCategories=Settings;DesktopSettings;\n\
             Keywords=night;light;flux;blue;red;warm;temperature;\n\
             StartupWMClass={APP_ID}\n"
        )
    }
}

fn write(path: Option<PathBuf>, body: &str) -> io::Result<()> {
    let path = path.ok_or_else(|| io::Error::other("no home folder"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, body)
}

fn remove(path: Option<PathBuf>) -> io::Result<()> {
    match path.map(fs::remove_file) {
        Some(Err(e)) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Let the desktop know launchers and icons changed (best effort; GNOME
/// and KDE also notice on their own)
fn refresh() {
    if let Some(dir) = dirs::data_dir() {
        let _ = Command::new("update-desktop-database")
            .arg(dir.join("applications"))
            .output();
        let _ = Command::new("gtk-update-icon-cache")
            .args(["-f", "-t"])
            .arg(dir.join("icons/hicolor"))
            .output();
    }
}

/// Add LibreFlux to the app launcher (with its icon) and start it at login
pub fn install() -> io::Result<()> {
    if sandboxed() {
        return Err(io::Error::other(
            "installed from a software store, which manages the launcher entry already",
        ));
    }
    set_autostart(true)?;
    add_launcher()
}

fn add_launcher() -> io::Result<()> {
    write(icon_file(), ICON_SVG)?;
    write(applications_file(), &entry(false))?;
    refresh();
    Ok(())
}

/// After an update, set up again whatever was set up before, for this copy
pub fn set_up_again() -> io::Result<()> {
    if autostart_enabled() {
        set_autostart(false)?;
        set_autostart(true)?;
    }
    if applications_file().is_some_and(|p| p.exists()) {
        add_launcher()?;
    }
    Ok(())
}

pub fn uninstall() -> io::Result<()> {
    if sandboxed() {
        return Err(io::Error::other(
            "installed from a software store: remove it there instead",
        ));
    }
    remove(applications_file())?;
    remove(autostart_file())?;
    remove(icon_file())?;
    refresh();
    Ok(())
}

pub fn autostart_enabled() -> bool {
    if packaging() == Packaging::Flatpak {
        // The host's autostart folder isn't visible in the sandbox, so
        // remember what was last asked of the portal
        return flatpak_autostart_marker().is_some_and(|p| p.exists());
    }
    autostart_file().is_some_and(|p| {
        fs::read_to_string(p).is_ok_and(|s| {
            !s.lines()
                .any(|l| l.trim() == "Hidden=true" || l.trim() == "X-GNOME-Autostart-enabled=false")
        })
    })
}

pub fn set_autostart(on: bool) -> io::Result<()> {
    match packaging() {
        Packaging::Flatpak => {
            request_background(on)?;
            let marker =
                flatpak_autostart_marker().ok_or_else(|| io::Error::other("no config folder"))?;
            if on {
                write(Some(marker), "")
            } else {
                remove(Some(marker))
            }
        }
        // In a snap, the config folder is the snap's own; snapd starts the
        // app from the entry there (see `autostart:` in snapcraft.yaml)
        _ if on => write(autostart_file(), &entry(true)),
        _ => remove(autostart_file()),
    }
}

fn flatpak_autostart_marker() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("libreflux").join("run-on-startup"))
}

/// Ask the desktop, through the Background portal, to start LibreFlux at
/// login (or not); the desktop may ask the user first
fn request_background(autostart: bool) -> io::Result<()> {
    let options = format!(
        "{{'reason': <'Keep the screen colour schedule running'>, \
         'autostart': <{autostart}>, 'commandline': <['libreflux', 'run']>}}"
    );
    let out = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--dest",
            "org.freedesktop.portal.Desktop",
            "--object-path",
            "/org/freedesktop/portal/desktop",
            "--method",
            "org.freedesktop.portal.Background.RequestBackground",
            "",
            &options,
        ])
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_paths_are_quoted_when_needed() {
        assert_eq!(
            exec_quote("/home/a/.local/bin/libreflux"),
            "/home/a/.local/bin/libreflux"
        );
        assert_eq!(
            exec_quote("/home/a/My Apps/LibreFlux.AppImage"),
            "\"/home/a/My Apps/LibreFlux.AppImage\""
        );
        assert_eq!(exec_quote("/tmp/a$b"), "\"/tmp/a\\$b\"");
    }

    #[test]
    fn entries() {
        let launcher = entry(false);
        assert!(launcher.contains(&format!("Icon={APP_ID}\n")));
        assert!(launcher.contains(" settings\n"));
        assert!(launcher.contains(&format!("StartupWMClass={APP_ID}\n")));
        let auto = entry(true);
        assert!(auto.contains("NoDisplay=true"));
        assert!(!auto.contains(" settings"));
        assert!(
            auto.contains(" run\n"),
            "autostart runs the background service"
        );
    }
}
