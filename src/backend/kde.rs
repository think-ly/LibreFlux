//! KDE Plasma Night Light (KWin). Night Light is switched to "always on"
//! (`Mode=Constant`) in `kwinrc`, its temperature set there, and KWin told
//! to reload. Live previews use KWin's own preview call, which its settings
//! page uses too, so dragging a slider doesn't rewrite the config file.

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{Backend, Run, round_temp};
use crate::colour::NEUTRAL_TEMP;
use crate::config::{state_dir, write_atomic};

const GROUP: &str = "NightColor";
const KEYS: [&str; 3] = ["Active", "Mode", "NightTemperature"];

/// KWin's night light D-Bus objects: Plasma 6, then Plasma 5.
const PREVIEW_APIS: [(&str, &str); 2] = [
    ("/org/kde/KWin/NightLight", "org.kde.KWin.NightLight"),
    ("/ColorCorrect", "org.kde.kwin.ColorCorrect"),
];

/// The user's own `[NightColor]` values (`None` = key wasn't set).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
struct Backup {
    active: Option<String>,
    mode: Option<String>,
    night_temperature: Option<String>,
}

pub struct Kde<R: Run> {
    run: R,
    applied: Option<u32>,
    /// `kwriteconfig6`, or `kwriteconfig5` on Plasma 5.
    write: &'static str,
    /// Which of `PREVIEW_APIS` works, once known; `Some(None)` = neither.
    preview_api: Option<Option<usize>>,
    previewing: bool,
    backup_path: PathBuf,
}

impl<R: Run> Kde<R> {
    /// Check KWin is running and its config tools are installed, and save the
    /// user's settings (unless a backup from an earlier run is still there).
    pub fn new(run: R) -> io::Result<Self> {
        Self::with_backup_path(run, state_dir().join("kde-night-light-backup.toml"))
    }

    fn with_backup_path(mut run: R, backup_path: PathBuf) -> io::Result<Self> {
        let (write, read) = if run.run("kwriteconfig6", &["--help"]).is_ok() {
            ("kwriteconfig6", "kreadconfig6")
        } else if run.run("kwriteconfig5", &["--help"]).is_ok() {
            ("kwriteconfig5", "kreadconfig5")
        } else {
            return Err(io::Error::other("kwriteconfig6/kwriteconfig5 not found"));
        };
        run.run(
            "dbus-send",
            &[
                "--session",
                "--print-reply",
                "--dest=org.kde.KWin",
                "/KWin",
                "org.freedesktop.DBus.Peer.Ping",
            ],
        )
        .map_err(|e| io::Error::other(format!("KWin is not running ({e})")))?;

        let mut me = Self {
            run,
            applied: None,
            write,
            preview_api: None,
            previewing: false,
            backup_path,
        };
        if !me.backup_path.exists() {
            let mut b = Backup::default();
            for (key, slot) in
                KEYS.into_iter()
                    .zip([&mut b.active, &mut b.mode, &mut b.night_temperature])
            {
                let v = me
                    .run
                    .run(read, &["--file", "kwinrc", "--group", GROUP, "--key", key])?;
                *slot = (!v.is_empty()).then_some(v);
            }
            let body = toml::to_string(&b).map_err(io::Error::other)?;
            write_atomic(&me.backup_path, body.as_bytes())?;
        }
        Ok(me)
    }

    fn set(&mut self, key: &str, value: &str) -> io::Result<()> {
        let write = self.write;
        self.run
            .run(
                write,
                &["--file", "kwinrc", "--group", GROUP, "--key", key, value],
            )
            .map(drop)
    }

    fn delete(&mut self, key: &str) -> io::Result<()> {
        let write = self.write;
        self.run
            .run(
                write,
                &[
                    "--file", "kwinrc", "--group", GROUP, "--key", key, "--delete",
                ],
            )
            .map(drop)
    }

    /// Ask KWin to re-read its configuration.
    fn reconfigure(&mut self) -> io::Result<()> {
        self.run
            .run(
                "dbus-send",
                &[
                    "--session",
                    "--print-reply",
                    "--dest=org.kde.KWin",
                    "/KWin",
                    "org.kde.KWin.reconfigure",
                ],
            )
            .map(drop)
    }

    /// Call `method` (with an optional argument) on whichever night light
    /// D-Bus API this KWin has. Returns `false` if neither exists.
    fn call_preview_api(&mut self, method: &str, arg: Option<&str>) -> bool {
        let candidates: Vec<usize> = match self.preview_api {
            Some(Some(i)) => vec![i],
            Some(None) => return false,
            None => (0..PREVIEW_APIS.len()).collect(),
        };
        for i in candidates {
            let (path, iface) = PREVIEW_APIS[i];
            let call = format!("{iface}.{method}");
            let mut args = vec![
                "--session",
                "--print-reply",
                "--dest=org.kde.KWin",
                path,
                &call,
            ];
            if let Some(a) = arg {
                args.push(a);
            }
            if self.run.run("dbus-send", &args).is_ok() {
                self.preview_api = Some(Some(i));
                return true;
            }
        }
        self.preview_api = Some(None);
        false
    }
}

impl<R: Run> Backend for Kde<R> {
    fn name(&self) -> &'static str {
        "KDE Night Light"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) {
            return Ok(());
        }
        let was_tinted = self.applied.is_some_and(|t| t < NEUTRAL_TEMP);
        if temp >= NEUTRAL_TEMP {
            self.set("Active", "false")?;
        } else {
            if !was_tinted {
                self.set("Mode", "Constant")?;
                self.set("Active", "true")?;
            }
            self.set("NightTemperature", &temp.to_string())?;
        }
        self.reconfigure()?;
        self.applied = Some(temp);
        Ok(())
    }

    fn preview(&mut self, temp: Option<u32>) -> io::Result<()> {
        match temp {
            Some(t) => {
                let arg = format!("uint32:{}", round_temp(t));
                if self.call_preview_api("preview", Some(&arg)) {
                    self.previewing = true;
                    Ok(())
                } else {
                    // No preview API (old KWin): fall back to really setting it.
                    self.apply(t)
                }
            }
            None => {
                if self.previewing {
                    self.previewing = false;
                    self.call_preview_api("stopPreview", None);
                }
                Ok(())
            }
        }
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.previewing {
            self.preview(None)?;
        }
        let Ok(body) = fs::read_to_string(&self.backup_path) else {
            return Ok(());
        };
        if let Ok(b) = toml::from_str::<Backup>(&body) {
            for (key, value) in KEYS
                .into_iter()
                .zip([b.active, b.mode, b.night_temperature])
            {
                match value {
                    Some(v) => self.set(key, &v)?,
                    None => self.delete(key)?,
                }
            }
            self.reconfigure()?;
        }
        self.applied = None;
        fs::remove_file(&self.backup_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::testing::Fake;

    fn tmpdir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("libreflux-test-kde-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A Plasma 6 session whose kwinrc has `Active=true` and nothing else.
    fn plasma6() -> Fake {
        Fake::default()
            .reply(
                "kreadconfig6 --file kwinrc --group NightColor --key Active",
                Some("true"),
            )
            .reply("kreadconfig6", Some(""))
    }

    #[test]
    fn needs_config_tools_and_kwin() {
        let dir = tmpdir("needs");
        let none = Fake::default()
            .reply("kwriteconfig6", None)
            .reply("kwriteconfig5", None);
        assert!(Kde::with_backup_path(none, dir.join("b.toml")).is_err());
        let no_kwin = Fake::default().reply("dbus-send", None);
        assert!(Kde::with_backup_path(no_kwin, dir.join("b.toml")).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_writes_kwinrc_and_reconfigures() {
        let dir = tmpdir("apply");
        let mut b = Kde::with_backup_path(plasma6(), dir.join("b.toml")).unwrap();
        b.run.calls.clear();
        b.apply(3000).unwrap();
        assert_eq!(
            b.run.calls,
            [
                "kwriteconfig6 --file kwinrc --group NightColor --key Mode Constant",
                "kwriteconfig6 --file kwinrc --group NightColor --key Active true",
                "kwriteconfig6 --file kwinrc --group NightColor --key NightTemperature 3000",
                "dbus-send --session --print-reply --dest=org.kde.KWin /KWin org.kde.KWin.reconfigure",
            ]
        );
        b.run.calls.clear();
        b.apply(2800).unwrap();
        assert_eq!(
            b.run.calls.len(),
            2,
            "only temperature + reconfigure: {:?}",
            b.run.calls
        );
        b.run.calls.clear();
        b.apply(NEUTRAL_TEMP).unwrap();
        assert_eq!(
            b.run.calls[0],
            "kwriteconfig6 --file kwinrc --group NightColor --key Active false"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn preview_uses_dbus_and_falls_back_to_plasma5_api() {
        let dir = tmpdir("preview");
        let fake = plasma6().reply(
            "dbus-send --session --print-reply --dest=org.kde.KWin /org/kde/KWin/NightLight",
            None,
        );
        let mut b = Kde::with_backup_path(fake, dir.join("b.toml")).unwrap();
        b.run.calls.clear();
        b.preview(Some(2000)).unwrap();
        assert_eq!(
            b.run.calls.last().unwrap(),
            "dbus-send --session --print-reply --dest=org.kde.KWin /ColorCorrect org.kde.kwin.ColorCorrect.preview uint32:2000"
        );
        b.run.calls.clear();
        b.preview(None).unwrap();
        assert_eq!(
            b.run.calls,
            [
                "dbus-send --session --print-reply --dest=org.kde.KWin /ColorCorrect org.kde.kwin.ColorCorrect.stopPreview"
            ]
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn restore_puts_back_set_keys_and_deletes_unset_ones() {
        let dir = tmpdir("restore");
        let mut b = Kde::with_backup_path(plasma6(), dir.join("b.toml")).unwrap();
        b.apply(2500).unwrap();
        b.run.calls.clear();
        b.restore().unwrap();
        assert_eq!(
            b.run.calls,
            [
                "kwriteconfig6 --file kwinrc --group NightColor --key Active true",
                "kwriteconfig6 --file kwinrc --group NightColor --key Mode --delete",
                "kwriteconfig6 --file kwinrc --group NightColor --key NightTemperature --delete",
                "dbus-send --session --print-reply --dest=org.kde.KWin /KWin org.kde.KWin.reconfigure",
            ]
        );
        assert!(!dir.join("b.toml").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
