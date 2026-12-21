//! Starting at login on macOS, through a launch agent: launchd starts
//! LibreFlux's background part from it when the user logs in

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::APP_ID;

/// Where an update has put this copy
static MOVED_TO: OnceLock<PathBuf> = OnceLock::new();

pub fn moved_to(path: &Path) {
    let _ = MOVED_TO.set(path.to_path_buf());
}

/// The program inside `LibreFlux.app` (macOS reports the path it was started
/// by, which may be the `libreflux` link)
pub fn self_path() -> PathBuf {
    MOVED_TO
        .get()
        .cloned()
        .or_else(|| std::env::current_exe().ok())
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .unwrap_or_else(|| PathBuf::from("libreflux"))
}

fn agent_file() -> Option<PathBuf> {
    Some(
        dirs::home_dir()?
            .join("Library/LaunchAgents")
            .join(format!("{APP_ID}.plist")),
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn agent(exe: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{APP_ID}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>run</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
        xml_escape(&exe.to_string_lossy())
    )
}

pub fn autostart_enabled() -> bool {
    agent_file().is_some_and(|p| p.exists())
}

pub fn set_autostart(on: bool) -> io::Result<()> {
    let path = agent_file().ok_or_else(|| io::Error::other("no home folder"))?;
    if !on {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let exe = self_path();
    // Opened straight from a download, macOS runs apps from a temporary
    // copy that's gone after a restart
    if exe.to_string_lossy().contains("/AppTranslocation/") {
        return Err(io::Error::other(
            "move LibreFlux to the Applications folder first",
        ));
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, agent(&exe))
}

/// Start LibreFlux at login (the app itself lives wherever the user put it,
/// normally Applications)
pub fn install() -> io::Result<()> {
    set_autostart(true)
}

pub fn uninstall() -> io::Result<()> {
    set_autostart(false)
}

/// After an update, set up again whatever was set up before, for this copy
pub fn set_up_again() -> io::Result<()> {
    if autostart_enabled() {
        set_autostart(false)?;
        set_autostart(true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_runs_the_background_part() {
        let plist = agent(Path::new(
            "/Applications/Libre & Flux.app/Contents/MacOS/libreflux",
        ));
        assert!(plist.contains(
            "<string>/Applications/Libre &amp; Flux.app/Contents/MacOS/libreflux</string>"
        ));
        assert!(plist.contains("<string>run</string>"));
    }
}
