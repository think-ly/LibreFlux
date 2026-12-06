//! Applies a colour temperature to the screen by driving the desktop's own
//! night light, so the compositor does the actual (smooth, all-monitor)
//! colour change:
//!
//! - [`gnome`]: GNOME Night Light, through its GSettings keys.
//! - [`kde`]: KDE Plasma Night Light, through KWin's config and D-Bus.

pub mod gnome;
pub mod kde;

use std::io;
use std::process::Command;

use crate::colour::{MIN_TEMP, NEUTRAL_TEMP};

pub trait Backend {
    /// Human-readable name, for messages.
    fn name(&self) -> &'static str;

    /// Set the screen to `temp` kelvin (`NEUTRAL_TEMP` or above means no tint).
    fn apply(&mut self, temp: u32) -> io::Result<()>;

    /// Show `temp` temporarily (while a slider is dragged), or end the
    /// preview with `None`. After ending a preview the caller calls
    /// [`Backend::apply`] again.
    fn preview(&mut self, temp: Option<u32>) -> io::Result<()> {
        match temp {
            Some(t) => self.apply(t),
            None => Ok(()),
        }
    }

    /// Forget what was last set, so the next `apply` writes everything again
    /// (in case something else changed the settings meanwhile).
    fn invalidate(&mut self);

    /// Put the desktop back the way it was before we started.
    fn restore(&mut self) -> io::Result<()>;
}

/// Pick the backend for this desktop. `LIBREFLUX_BACKEND=gnome|kde` forces one.
pub fn detect() -> io::Result<Box<dyn Backend>> {
    let forced = std::env::var("LIBREFLUX_BACKEND")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let gnome = || gnome::Gnome::new(System).map(|b| Box::new(b) as Box<dyn Backend>);
    let kde = || kde::Kde::new(System).map(|b| Box::new(b) as Box<dyn Backend>);
    match forced.as_str() {
        "gnome" => return gnome(),
        "kde" => return kde(),
        "" => {}
        other => {
            return Err(io::Error::other(format!(
                "unknown LIBREFLUX_BACKEND {other:?}"
            )));
        }
    }
    if desktop.contains("kde") {
        kde()
    } else if desktop.contains("gnome") {
        gnome()
    } else {
        // Unknown desktop: try both, report both failures.
        gnome().or_else(|ge| {
            kde().map_err(|ke| {
                io::Error::other(format!(
                    "no supported night light found (GNOME: {ge}; KDE: {ke})"
                ))
            })
        })
    }
}

/// Clamp to what night lights accept and round to 10 K: finer steps aren't
/// visible and just cause churn.
pub fn round_temp(temp: u32) -> u32 {
    (temp.clamp(MIN_TEMP, NEUTRAL_TEMP) + 5) / 10 * 10
}

/// Runs external commands. Real backends use [`System`]; tests record calls.
pub trait Run {
    /// Run `prog args…`, returning trimmed stdout, or an error with stderr.
    fn run(&mut self, prog: &str, args: &[&str]) -> io::Result<String>;
}

pub struct System;

impl Run for System {
    fn run(&mut self, prog: &str, args: &[&str]) -> io::Result<String> {
        let out = Command::new(prog).args(args).output()?;
        if !out.status.success() {
            return Err(io::Error::other(format!(
                "{prog} {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// Records every command; answers from a list of (prefix, reply) rules.
    /// A reply of `None` makes that command fail.
    #[derive(Default)]
    pub struct Fake {
        pub calls: Vec<String>,
        pub rules: Vec<(String, Option<String>)>,
    }

    impl Fake {
        pub fn reply(mut self, prefix: &str, reply: Option<&str>) -> Self {
            self.rules.push((prefix.into(), reply.map(String::from)));
            self
        }
    }

    impl Run for Fake {
        fn run(&mut self, prog: &str, args: &[&str]) -> io::Result<String> {
            let line = format!("{prog} {}", args.join(" "));
            self.calls.push(line.clone());
            for (prefix, reply) in &self.rules {
                if line.starts_with(prefix.as_str()) {
                    return reply
                        .clone()
                        .ok_or_else(|| io::Error::other("fake failure"));
                }
            }
            Ok(String::new())
        }
    }
}
