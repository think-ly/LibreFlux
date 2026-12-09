//! GNOME Night Light: kept on with an all-day manual schedule, and its
//! temperature set to whatever the schedule wants

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{Backend, Run, round_temp};
use crate::colour::NEUTRAL_TEMP;
use crate::config::{state_dir, write_atomic};

const SCHEMA: &str = "org.gnome.settings-daemon.plugins.color";

/// The user's own Night Light settings, saved so Quit can put them back
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct Backup {
    enabled: bool,
    temperature: u32,
    schedule_automatic: bool,
    schedule_from: f64,
    schedule_to: f64,
}

pub struct Gnome<R: Run> {
    run: R,
    applied: Option<u32>,
    backup_path: PathBuf,
}

impl<R: Run> Gnome<R> {
    /// Check GNOME Night Light is available and save the user's settings
    /// (unless a backup from an earlier run is still there)
    pub fn new(run: R) -> io::Result<Self> {
        Self::with_backup_path(run, state_dir().join("gnome-night-light-backup.toml"))
    }

    fn with_backup_path(run: R, backup_path: PathBuf) -> io::Result<Self> {
        let mut me = Self {
            run,
            applied: None,
            backup_path,
        };
        me.get("night-light-enabled").map_err(|e| {
            io::Error::other(format!(
                "GNOME Night Light settings are not available ({e})"
            ))
        })?;
        if !me.backup_path.exists() {
            let backup = Backup {
                enabled: me.get("night-light-enabled")? == "true",
                temperature: parse_u32(&me.get("night-light-temperature")?).unwrap_or(4000),
                schedule_automatic: me.get("night-light-schedule-automatic")? == "true",
                schedule_from: me.get("night-light-schedule-from")?.parse().unwrap_or(20.0),
                schedule_to: me.get("night-light-schedule-to")?.parse().unwrap_or(6.0),
            };
            let body = toml::to_string(&backup).map_err(io::Error::other)?;
            write_atomic(&me.backup_path, body.as_bytes())?;
        }
        Ok(me)
    }

    fn get(&mut self, key: &str) -> io::Result<String> {
        self.run.run("gsettings", &["get", SCHEMA, key])
    }

    fn set(&mut self, key: &str, value: &str) -> io::Result<()> {
        self.run
            .run("gsettings", &["set", SCHEMA, key, value])
            .map(drop)
    }
}

impl<R: Run> Backend for Gnome<R> {
    fn name(&self) -> &'static str {
        "GNOME Night Light"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) {
            return Ok(());
        }
        let was_tinted = self.applied.is_some_and(|t| t < NEUTRAL_TEMP);
        if temp >= NEUTRAL_TEMP {
            self.set("night-light-enabled", "false")?;
        } else if was_tinted {
            // Night Light is already set up; only the colour changes
            self.set("night-light-temperature", &temp.to_string())?;
        } else {
            self.set("night-light-schedule-automatic", "false")?;
            // from == to means "all day" to GNOME
            self.set("night-light-schedule-from", "0.0")?;
            self.set("night-light-schedule-to", "0.0")?;
            self.set("night-light-temperature", &temp.to_string())?;
            self.set("night-light-enabled", "true")?;
        }
        self.applied = Some(temp);
        Ok(())
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn hand_over(&mut self) -> io::Result<()> {
        // Left on at its colour; the backup stays for the final restore
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        let Ok(body) = fs::read_to_string(&self.backup_path) else {
            return Ok(());
        };
        if let Ok(b) = toml::from_str::<Backup>(&body) {
            self.set(
                "night-light-schedule-automatic",
                &b.schedule_automatic.to_string(),
            )?;
            self.set(
                "night-light-schedule-from",
                &format!("{:?}", b.schedule_from),
            )?;
            self.set("night-light-schedule-to", &format!("{:?}", b.schedule_to))?;
            self.set("night-light-temperature", &b.temperature.to_string())?;
            self.set("night-light-enabled", &b.enabled.to_string())?;
        }
        self.applied = None;
        fs::remove_file(&self.backup_path)
    }
}

/// Parse gsettings output such as `uint32 4000`
fn parse_u32(s: &str) -> Option<u32> {
    s.rsplit(' ').next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::testing::Fake;

    fn backend(dir: &std::path::Path) -> Gnome<Fake> {
        let fake = Fake::default().reply("gsettings get", Some("true"));
        Gnome::with_backup_path(fake, dir.join("backup.toml")).unwrap()
    }

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "libreflux-test-gnome-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn first_tint_sets_up_schedule_then_only_temperature() {
        let dir = tmpdir("tint");
        let mut b = backend(&dir);
        b.run.calls.clear();
        b.apply(3000).unwrap();
        assert!(
            b.run
                .calls
                .iter()
                .any(|c| c.ends_with("night-light-schedule-to 0.0"))
        );
        assert!(
            b.run
                .calls
                .last()
                .unwrap()
                .ends_with("night-light-enabled true")
        );
        b.run.calls.clear();
        b.apply(2504).unwrap(); // rounds to 2500
        assert_eq!(
            b.run.calls,
            [format!(
                "gsettings set {SCHEMA} night-light-temperature 2500"
            )]
        );
        b.run.calls.clear();
        b.apply(2500).unwrap();
        assert!(
            b.run.calls.is_empty(),
            "unchanged colour shouldn't run anything"
        );
        b.apply(NEUTRAL_TEMP).unwrap();
        assert_eq!(
            b.run.calls,
            [format!("gsettings set {SCHEMA} night-light-enabled false")]
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn restore_removes_backup() {
        let dir = tmpdir("restore");
        let mut b = backend(&dir);
        assert!(dir.join("backup.toml").exists());
        b.restore().unwrap();
        assert!(!dir.join("backup.toml").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
