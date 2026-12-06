//! Desktop integration: the app-launcher entry, its icon, and starting at
//! login. These follow the freedesktop.org standards, so they work the same
//! on GNOME, KDE Plasma and other desktops.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use crate::APP_ID;

const ICON_SVG: &str = include_str!("../assets/io.github.think_ly.LibreFlux.svg");

/// The program to run for LibreFlux. Inside an AppImage this is the
/// `.AppImage` file itself, not the temporary mount it runs from (which
/// disappears when the process that mounted it exits).
pub fn self_path() -> PathBuf {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("libreflux"))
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

/// Quote a path for a desktop file's `Exec=` line.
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
/// the background service at login (autostart).
fn entry(autostart: bool) -> String {
    let exe = exec_quote(&self_path().to_string_lossy());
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
             Exec={exe} settings\nIcon={APP_ID}\nCategories=Utility;Settings;\n\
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
/// and KDE also notice on their own).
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

/// Add LibreFlux to the app launcher (with its icon) and start it at login.
pub fn install() -> io::Result<()> {
    write(icon_file(), ICON_SVG)?;
    write(applications_file(), &entry(false))?;
    set_autostart(true)?;
    refresh();
    Ok(())
}

/// Remove what [`install`] added.
pub fn uninstall() -> io::Result<()> {
    remove(applications_file())?;
    remove(autostart_file())?;
    remove(icon_file())?;
    refresh();
    Ok(())
}

/// Whether LibreFlux starts at login.
pub fn autostart_enabled() -> bool {
    autostart_file().is_some_and(|p| {
        fs::read_to_string(p).is_ok_and(|s| {
            !s.lines()
                .any(|l| l.trim() == "Hidden=true" || l.trim() == "X-GNOME-Autostart-enabled=false")
        })
    })
}

pub fn set_autostart(on: bool) -> io::Result<()> {
    if on {
        write(autostart_file(), &entry(true))
    } else {
        remove(autostart_file())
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
