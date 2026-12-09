//! KDE Plasma Night Light (KWin); Night Light is switched to "always on"
//! (`Mode=Constant`) in `kwinrc`, its temperature set there, and KWin told
//! to reload; previews use KWin's own preview call instead of rewriting the
//! config file

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{Backend, Run, kconfig, round_temp};
use crate::colour::NEUTRAL_TEMP;
use crate::config::{state_dir, write_atomic};

const GROUP: &str = "NightColor";
const KEYS: [&str; 3] = ["Active", "Mode", "NightTemperature"];

/// KWin's night light D-Bus objects: Plasma 6, then Plasma 5
const PREVIEW_APIS: [(&str, &str); 2] = [
    ("/org/kde/KWin/NightLight", "org.kde.KWin.NightLight"),
    ("/ColorCorrect", "org.kde.kwin.ColorCorrect"),
];

/// The user's own `[NightColor]` values (`None` = key wasn't set)
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
struct Backup {
    active: Option<String>,
    mode: Option<String>,
    night_temperature: Option<String>,
}

pub struct Kde<R: Run> {
    run: R,
    applied: Option<u32>,
    kwinrc: PathBuf,
    /// Which of `PREVIEW_APIS` works, once known; `Some(None)` = neither
    preview_api: Option<Option<usize>>,
    previewing: bool,
    backup_path: PathBuf,
}

impl<R: Run> Kde<R> {
    /// Check KWin is running and save the user's settings (unless a backup
    /// from an earlier run is still there)
    pub fn new(run: R) -> io::Result<Self> {
        let kwinrc = dirs::config_dir()
            .ok_or_else(|| io::Error::other("no config folder"))?
            .join("kwinrc");
        Self::with_paths(run, kwinrc, state_dir().join("kde-night-light-backup.toml"))
    }

    fn with_paths(mut run: R, kwinrc: PathBuf, backup_path: PathBuf) -> io::Result<Self> {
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

        let me = Self {
            run,
            applied: None,
            kwinrc,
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
                *slot = kconfig::read(&me.kwinrc, GROUP, key);
            }
            let body = toml::to_string(&b).map_err(io::Error::other)?;
            write_atomic(&me.backup_path, body.as_bytes())?;
        }
        Ok(me)
    }

    fn set(&mut self, key: &str, value: &str) -> io::Result<()> {
        kconfig::write(&self.kwinrc, GROUP, key, Some(value))
    }

    fn delete(&mut self, key: &str) -> io::Result<()> {
        kconfig::write(&self.kwinrc, GROUP, key, None)
    }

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
    /// D-Bus API this KWin has; returns `false` if neither exists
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
                    // No preview API (old KWin): fall back to really setting it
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

    fn hand_over(&mut self) -> io::Result<()> {
        // Left on at its colour; the backup stays for the final restore
        Ok(())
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

    /// A KWin session whose kwinrc has `Active=true` in `[NightColor]`
    fn kde(dir: &std::path::Path, fake: Fake) -> Kde<Fake> {
        let kwinrc = dir.join("kwinrc");
        fs::write(
            &kwinrc,
            "[Compositing]\nBackend=OpenGL\n\n[NightColor]\nActive=true\n",
        )
        .unwrap();
        Kde::with_paths(fake, kwinrc, dir.join("b.toml")).unwrap()
    }

    const RECONFIGURE: &str =
        "dbus-send --session --print-reply --dest=org.kde.KWin /KWin org.kde.KWin.reconfigure";

    #[test]
    fn needs_kwin() {
        let dir = tmpdir("needs");
        let no_kwin = Fake::default().reply("dbus-send", None);
        assert!(Kde::with_paths(no_kwin, dir.join("kwinrc"), dir.join("b.toml")).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn apply_writes_kwinrc_and_reconfigures() {
        let dir = tmpdir("apply");
        let mut b = kde(&dir, Fake::default());
        b.run.calls.clear();
        b.apply(3000).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("kwinrc")).unwrap(),
            "[Compositing]\nBackend=OpenGL\n\n[NightColor]\nActive=true\nMode=Constant\nNightTemperature=3000\n"
        );
        assert_eq!(b.run.calls, [RECONFIGURE]);
        b.apply(NEUTRAL_TEMP).unwrap();
        assert_eq!(
            kconfig::read(&dir.join("kwinrc"), GROUP, "Active").as_deref(),
            Some("false")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn preview_uses_dbus_and_falls_back_to_plasma5_api() {
        let dir = tmpdir("preview");
        let fake = Fake::default().reply(
            "dbus-send --session --print-reply --dest=org.kde.KWin /org/kde/KWin/NightLight",
            None,
        );
        let mut b = kde(&dir, fake);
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
    fn restore_puts_the_users_settings_back() {
        let dir = tmpdir("restore");
        let mut b = kde(&dir, Fake::default());
        b.apply(2500).unwrap();
        b.restore().unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("kwinrc")).unwrap(),
            "[Compositing]\nBackend=OpenGL\n\n[NightColor]\nActive=true\n"
        );
        assert!(!dir.join("b.toml").exists());
        let _ = fs::remove_dir_all(dir);
    }
}
