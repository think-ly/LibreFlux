//! LibreFlux: a f.lux-style screen colour scheduler for Linux desktops and
//! Windows

// No console window on Windows
#![cfg_attr(windows, windows_subsystem = "windows")]

mod backend;
mod colour;
mod config;
#[cfg(unix)]
mod desktop;
mod gui;
mod panel;
mod schedule;
mod sun;
mod tray;
#[cfg(windows)]
mod win;
#[cfg(unix)]
mod x11;
mod zip;

#[cfg(windows)]
use win::{desktop, screen};
#[cfg(unix)]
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
  resume          Resume the schedule
  quit            Quit LibreFlux (and close its window)
  install         Add LibreFlux to the app launcher and start it at login
  uninstall       Undo `install`
  status          Print the current colour temperature
  help            Show this help";

#[cfg(windows)]
const WINDOWS_USAGE: &str =
    "  unlock          Let Windows show warmer colours (asks for administrator
                  permission; sign out and back in afterwards)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if !matches!(
        args.first().map(String::as_str),
        None | Some("run" | "settings")
    ) {
        win::attach_console();
    }
    let result: Result<(), String> = match args.first().map(String::as_str) {
        // Opening LibreFlux from the Start menu shows the window (which
        // starts the background part too)
        #[cfg(windows)]
        None => gui::run().map_err(|e| e.to_string()),
        #[cfg(windows)]
        Some("unlock") => backend::windows_gamma::unlock_full_range()
            .map(|()| println!("Done. Sign out and back in for it to take effect."))
            .map_err(|e| e.to_string()),
        #[cfg(unix)]
        None => tray::run().map_err(|e| e.to_string()),
        Some("run") => tray::run().map_err(|e| e.to_string()),
        Some("settings") => gui::run().map_err(|e| e.to_string()),
        Some("toggle") => tray::toggle_pause()
            .map(|paused| println!("{}", if paused { "paused" } else { "resumed" }))
            .map_err(|e| e.to_string()),
        Some("pause") => match args.get(1).map(|m| m.parse::<i64>()) {
            None => tray::pause_indefinitely().map_err(|e| e.to_string()),
            Some(Ok(m)) if m > 0 => tray::pause_for(m).map_err(|e| e.to_string()),
            Some(_) => Err("pause takes a number of minutes".into()),
        },
        Some("resume") => tray::resume().map_err(|e| e.to_string()),
        Some("quit") => gui::request_quit().map_err(|e| e.to_string()),
        Some("install") => desktop::install()
            .map(|()| {
                #[cfg(unix)]
                let place = "your app launcher and will start when you log in";
                #[cfg(windows)]
                let place = "the Start menu and will start when you sign in";
                println!(
                    "LibreFlux is in {place}.\n\
                     Run `{} uninstall` to remove it.",
                    desktop::self_path().display()
                )
            })
            .map_err(|e| e.to_string()),
        Some("uninstall") => desktop::uninstall()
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
