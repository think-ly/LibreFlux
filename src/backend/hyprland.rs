//! Hyprland, through hyprsunset and its `hyprctl hyprsunset` commands;
//! hyprsunset is started if it isn't running, and stopped again on quit if
//! LibreFlux started it

use std::io;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::{Backend, Run, round_temp};
use crate::colour::NEUTRAL_TEMP;

pub struct Hyprland<R: Run> {
    run: R,
    started: Option<Child>,
    applied: Option<u32>,
}

impl<R: Run> Hyprland<R> {
    pub fn new(mut run: R) -> io::Result<Self> {
        run.run("hyprctl", &["version"])
            .map_err(|e| io::Error::other(format!("hyprctl isn't working ({e})")))?;
        let mut started = None;
        if run.run("hyprctl", &["hyprsunset", "profile"]).is_err() {
            let child = Command::new("hyprsunset")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| io::Error::other(format!("hyprsunset isn't installed ({e})")))?;
            started = Some(child);
            let deadline = Instant::now() + Duration::from_secs(3);
            while run.run("hyprctl", &["hyprsunset", "profile"]).is_err() {
                if Instant::now() > deadline {
                    if let Some(mut c) = started.take() {
                        let _ = c.kill();
                    }
                    return Err(io::Error::other("hyprsunset didn't start"));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(Self {
            run,
            started,
            applied: None,
        })
    }

    fn hyprsunset(&mut self, args: &[&str]) -> io::Result<()> {
        let mut full = vec!["hyprsunset"];
        full.extend_from_slice(args);
        let out = self.run.run("hyprctl", &full)?;
        // hyprctl reports some failures on stdout with a zero exit code
        if out.to_ascii_lowercase().contains("error") || out.contains("invalid") {
            return Err(io::Error::other(format!(
                "hyprctl hyprsunset {}: {out}",
                args.join(" ")
            )));
        }
        Ok(())
    }
}

impl<R: Run> Backend for Hyprland<R> {
    fn name(&self) -> &'static str {
        "Hyprland (hyprsunset)"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) {
            return Ok(());
        }
        if temp >= NEUTRAL_TEMP {
            self.hyprsunset(&["identity"])?;
        } else {
            self.hyprsunset(&["temperature", &temp.to_string()])?;
        }
        self.applied = Some(temp);
        Ok(())
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn restore(&mut self) -> io::Result<()> {
        self.applied = None;
        let result = self.hyprsunset(&["identity"]);
        if let Some(mut child) = self.started.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::testing::Fake;

    #[test]
    fn uses_hyprsunset_commands() {
        let mut h = Hyprland::new(Fake::default()).unwrap();
        h.run.calls.clear();
        h.apply(3000).unwrap();
        h.apply(3004).unwrap(); // same after rounding: nothing sent
        h.apply(NEUTRAL_TEMP).unwrap();
        assert_eq!(
            h.run.calls,
            [
                "hyprctl hyprsunset temperature 3000",
                "hyprctl hyprsunset identity"
            ]
        );
    }

    #[test]
    fn needs_hyprctl() {
        assert!(Hyprland::new(Fake::default().reply("hyprctl version", None)).is_err());
    }

    #[test]
    fn reports_hyprctl_errors() {
        let fake = Fake::default().reply(
            "hyprctl hyprsunset temperature",
            Some("error: no such command"),
        );
        let mut h = Hyprland::new(fake).unwrap();
        assert!(h.apply(3000).is_err());
    }
}
