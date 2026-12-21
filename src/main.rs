//! LibreFlux: a f.lux-style screen colour scheduler for Linux desktops,
//! Windows and macOS

// No console window on Windows
#![cfg_attr(windows, windows_subsystem = "windows")]

mod backend;
mod colour;
mod command;
mod config;
#[cfg(freedesktop)]
mod desktop;
mod gui;
#[cfg(target_os = "macos")]
mod mac;
mod panel;
mod schedule;
mod sun;
mod tray;
mod update;
#[cfg(windows)]
mod win;
#[cfg(freedesktop)]
mod x11;
mod zip;

#[cfg(target_os = "macos")]
use mac::{desktop, screen};
#[cfg(windows)]
use win::{desktop, screen};
#[cfg(freedesktop)]
use x11 as screen;

use std::process::ExitCode;

use chrono::Local;

/// The app's ID: the launcher entry and icon are named after it, and the
/// settings window reports it so the desktop can match the two
pub const APP_ID: &str = "io.github.think_ly.LibreFlux";

const USAGE: &str = "\
Usage: libreflux [COMMAND]

Commands:
  (none)          Run in the background with a tray icon
  settings        Open the settings window
  toggle          Pause if running, resume if paused (for a keyboard shortcut)
  pause [MIN]     Pause for MIN minutes (default: until resumed)
  resume          Resume (and turn on or start LibreFlux if needed)
  quit            Quit LibreFlux (and close its window)
  install         Add LibreFlux to the app launcher and start it at login
  uninstall       Undo `install`
  status          Print the current colour temperature
  update          Update to the latest version, if there's a newer one
  help            Show this help";

#[cfg(windows)]
const WINDOWS_USAGE: &str =
    "  unlock          Let Windows show warmer colours (asks for administrator
                  permission; restart Windows afterwards)";

fn main() -> ExitCode {
    #[cfg(freedesktop)]
    desktop::keep_mount_to_self();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Builds run from a build folder don't take over the command; the old
    // version runs `upgrade` on the new one from where it was downloaded
    if !cfg!(debug_assertions)
        && !matches!(
            args.first().map(String::as_str),
            Some("install" | "uninstall" | "upgrade")
        )
    {
        let _ = command::ensure(false);
    }
    #[cfg(windows)]
    if !matches!(
        args.first().map(String::as_str),
        None | Some("run" | "settings" | "upgrade")
    ) {
        win::attach_console();
    }
    let result: Result<(), String> = match args.first().map(String::as_str) {
        // Opening LibreFlux from the Start menu or Finder shows the window
        // (which starts the background part too)
        #[cfg(not(freedesktop))]
        None => gui::run(false).map_err(|e| e.to_string()),
        #[cfg(windows)]
        Some("unlock") => backend::windows_gamma::unlock_full_range()
            .map(|()| println!("Done. Restart Windows for it to take effect."))
            .map_err(|e| e.to_string()),
        #[cfg(freedesktop)]
        None => tray::run().map_err(|e| e.to_string()),
        Some("run") => {
            // Not for people: how an update starts the new version
            if let (Some("--take-over"), Some(token)) =
                (args.get(1).map(String::as_str), args.get(2))
            {
                tray::take_over(token);
            }
            tray::run().map_err(|e| e.to_string())
        }
        // "settings updated" is how an update reopens the window
        Some("settings") => {
            gui::run(args.get(1).is_some_and(|a| a == "updated")).map_err(|e| e.to_string())
        }
        Some("toggle") => match tray::toggle_pause() {
            Ok(true) => pause_done(),
            Ok(false) => resume_done(),
            Err(e) => Err(e.to_string()),
        },
        Some("pause") => match args.get(1).map(|m| m.parse::<i64>()) {
            None => pause(tray::pause_indefinitely),
            Some(Ok(m)) if m > 0 => pause(|| tray::pause_for(m)),
            Some(_) => Err("pause takes a number of minutes".into()),
        },
        Some("resume") => tray::resume()
            .map_err(|e| e.to_string())
            .and_then(|()| resume_done()),
        Some("quit") => gui::request_quit().map_err(|e| e.to_string()),
        Some("install") => install(),
        Some("uninstall") => desktop::uninstall()
            .and_then(|()| command::remove())
            .map(|()| println!("Removed LibreFlux from the app launcher and from startup."))
            .map_err(|e| e.to_string()),
        Some("status") => {
            let t = schedule::target(
                &config::Config::load(),
                &config::Control::load(),
                Local::now(),
            );
            println!("{}", tray::status_line(&t));
            Ok(())
        }
        Some("update") => update::run(),
        // Not for people: the old version runs this on the new one
        Some("upgrade") => match args.get(1) {
            Some(target) => update::upgrade(target.as_ref()),
            None => Err("upgrade takes the path of the LibreFlux to replace".into()),
        },
        Some("help" | "-h" | "--help") => {
            println!("{USAGE}");
            #[cfg(windows)]
            println!("{WINDOWS_USAGE}");
            Ok(())
        }
        Some(other) => Err(format!("unknown command {other:?}\n\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("libreflux: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Pause (only meaningful while LibreFlux is running)
fn pause(f: impl FnOnce() -> std::io::Result<()>) -> Result<(), String> {
    if !tray::is_running() {
        return Err("LibreFlux isn't running, so the screen colour is untouched already".into());
    }
    f().map_err(|e| e.to_string())?;
    pause_done()
}

fn pause_done() -> Result<(), String> {
    let until = config::Control::load().paused_until;
    match until.and_then(|t| chrono::DateTime::from_timestamp(t, 0)) {
        Some(t) if until != Some(i64::MAX) => {
            println!("Paused until {}", t.with_timezone(&Local).format("%H:%M"))
        }
        _ => println!("Paused until you resume"),
    }
    Ok(())
}

/// After resuming, start LibreFlux if it isn't running, so it takes effect
fn resume_done() -> Result<(), String> {
    if tray::is_running() {
        println!("Resumed");
    } else {
        tray::ensure_running();
        println!("Resumed, and started LibreFlux");
    }
    Ok(())
}

/// Install, or if LibreFlux already starts at login, offer to set that up
/// again (the same as turning "Run on startup" off and on)
fn install() -> Result<(), String> {
    if desktop::autostart_enabled() {
        print!("Already installed. Uninstall and reinstall the service to start at boot? [Y/n] ");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let mut answer = String::new();
        // No terminal to ask on counts as the default, yes
        let _ = std::io::stdin().read_line(&mut answer);
        if answer.trim().to_ascii_lowercase().starts_with('n') {
            let _ = command::ensure(true);
            println!("Left as it was.");
            return Ok(());
        }
        desktop::set_autostart(false).map_err(|e| e.to_string())?;
    }
    desktop::install().map_err(|e| e.to_string())?;
    #[cfg(freedesktop)]
    let place = "your app launcher and will start when you log in";
    #[cfg(windows)]
    let place = "the Start menu and will start when you sign in";
    #[cfg(target_os = "macos")]
    let place = "set to start when you log in";
    let command = match command::ensure(true) {
        Ok(true) => {
            println!("LibreFlux is in {place}.\nIn new terminals, it's the `libreflux` command.");
            "libreflux".to_string()
        }
        result => {
            if let Err(e) = result {
                eprintln!("libreflux: couldn't add the `libreflux` command: {e}");
            }
            println!("LibreFlux is in {place}.");
            desktop::self_path().display().to_string()
        }
    };
    println!("Run `{command} uninstall` to remove it.");
    Ok(())
}
