//! The `libreflux` command for terminals, set up without administrator
//! rights: a link to LibreFlux in `~/.local/bin` on Linux and macOS, and a
//! one-line script in a folder added to the user's `PATH` on Windows
//!
//! LibreFlux checks it each time it starts, and `install` and updates set it
//! up again

use std::io;

/// Make sure `libreflux` runs this copy of LibreFlux, and say if it does;
/// unless `claim` is set (`install` and updates), a command that runs another
/// copy is left alone
pub fn ensure(claim: bool) -> io::Result<bool> {
    imp::ensure(claim)
}

/// Undo `ensure`, if the command is still this copy's
pub fn remove() -> io::Result<()> {
    imp::remove()
}

#[cfg(unix)]
mod imp {
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};

    use crate::desktop;

    const NAME: &str = "libreflux";

    fn bin_dir() -> Option<PathBuf> {
        #[cfg(freedesktop)]
        return dirs::executable_dir();
        #[cfg(target_os = "macos")]
        return dirs::home_dir().map(|h| h.join(".local/bin"));
    }

    /// What the command should run, if this copy can have one
    fn target() -> Option<PathBuf> {
        // Packages and stores put a `libreflux` on PATH themselves
        #[cfg(freedesktop)]
        return match desktop::packaging() {
            desktop::Packaging::AppImage(p) => fs::canonicalize(p).ok(),
            _ => None,
        };
        // Only an app bundle that stays where it is (not a build folder, or
        // the temporary copy macOS runs a download from)
        #[cfg(target_os = "macos")]
        {
            let exe = fs::canonicalize(desktop::self_path()).ok()?;
            let s = exe.to_string_lossy();
            (s.contains(".app/Contents/MacOS/") && !s.contains("/AppTranslocation/")).then_some(exe)
        }
    }

    pub fn ensure(claim: bool) -> io::Result<bool> {
        let (Some(dir), Some(target)) = (bin_dir(), target()) else {
            return Ok(false);
        };
        let changed = link(&dir, &target, claim)?;
        if (changed || claim)
            && let Some(home) = dirs::home_dir()
        {
            add_to_shell_path(&home, &dir)?;
        }
        Ok(fs::canonicalize(dir.join(NAME)).is_ok_and(|p| p == target))
    }

    /// Point `dir/libreflux` at `target`; false if it was already, or is
    /// someone else's
    pub(super) fn link(dir: &Path, target: &Path, claim: bool) -> io::Result<bool> {
        let path = dir.join(NAME);
        match fs::symlink_metadata(&path) {
            // A program of its own (maybe this very AppImage, renamed)
            Ok(m) if !m.is_symlink() => return Ok(false),
            Ok(_) => match fs::canonicalize(&path) {
                Ok(p) if p == target => return Ok(false),
                Ok(_) if !claim => return Ok(false),
                // Points at something that's gone, or `claim`
                _ => {}
            },
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            Err(_) => {}
        }
        fs::create_dir_all(dir)?;
        let new = dir.join(format!(".{NAME}.new"));
        let _ = fs::remove_file(&new);
        std::os::unix::fs::symlink(target, &new)?;
        fs::rename(&new, &path)?;
        Ok(true)
    }

    pub fn remove() -> io::Result<()> {
        let (Some(dir), Some(target)) = (bin_dir(), target()) else {
            return Ok(());
        };
        unlink(&dir, &target)
    }

    pub(super) fn unlink(dir: &Path, target: &Path) -> io::Result<()> {
        let path = dir.join(NAME);
        let ours = fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink())
            && fs::canonicalize(&path).map_or(true, |p| p == target);
        if ours {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// `~/.local/bin` is on PATH on most Linux desktops, but not on macOS
    /// or Arch Linux, say; add it to the shell's startup file if nothing
    /// mentions it yet
    pub(super) fn add_to_shell_path(home: &Path, dir: &Path) -> io::Result<()> {
        // A custom XDG_BIN_HOME is the user's to set up
        if dir != home.join(".local/bin") {
            return Ok(());
        }
        let on_path =
            std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir));
        let startup = [
            ".profile",
            ".bash_profile",
            ".bashrc",
            ".zprofile",
            ".zshrc",
            ".zshenv",
        ];
        let mentioned = startup
            .iter()
            .any(|f| fs::read_to_string(home.join(f)).is_ok_and(|s| s.contains(".local/bin")));
        if on_path || mentioned {
            return Ok(());
        }
        // The default shell's file first, created if need be
        let files: [&str; 2] = if cfg!(target_os = "macos") {
            [".zshrc", ".bash_profile"]
        } else {
            [".bashrc", ".zshrc"]
        };
        for (i, f) in files.iter().enumerate() {
            let path = home.join(f);
            if i == 0 || path.exists() {
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)?
                    .write_all(
                        b"\n# Added by LibreFlux, for the `libreflux` command\n\
                          export PATH=\"$HOME/.local/bin:$PATH\"\n",
                    )?;
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
mod imp {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_EXPAND_SZ};

    use crate::desktop;
    use crate::win;

    fn bin_dir() -> io::Result<PathBuf> {
        Ok(desktop::install_dir()?.join("bin"))
    }

    pub fn ensure(_claim: bool) -> io::Result<bool> {
        let dir = bin_dir()?;
        let installed = desktop::install_dir()?.join("LibreFlux.exe");
        // The installed copy wins, wherever this one is
        let exe = if installed.exists() {
            installed
        } else {
            desktop::self_path()
        };
        let Some(body) = script(&exe, &dir, dirs::home_dir().as_deref()) else {
            return Ok(false);
        };
        let path = dir.join("libreflux.cmd");
        if fs::read_to_string(&path).ok().as_deref() != Some(&body) {
            fs::create_dir_all(&dir)?;
            fs::write(&path, body)?;
        }
        let (entry, absolute) = path_entry(&dir);
        let (stored, kind) = win::reg_raw_string(HKEY_CURRENT_USER, ENV_KEY, "Path")?
            .unwrap_or((String::new(), REG_EXPAND_SZ));
        if let Some(path) = super::with_entry(&stored, &entry, &absolute) {
            set_path(&path, kind)?;
        }
        Ok(true)
    }

    const ENV_KEY: &str = "Environment";

    /// How the folder goes in PATH (as Windows itself writes its own
    /// folders there), and what it expands to
    fn path_entry(dir: &Path) -> (String, String) {
        let absolute = dir.display().to_string();
        match dirs::data_local_dir().and_then(|d| dir.strip_prefix(d).ok().map(Path::to_path_buf)) {
            Some(rest) => (format!(r"%LOCALAPPDATA%\{}", rest.display()), absolute),
            None => (absolute.clone(), absolute),
        }
    }

    /// Store the user's PATH, and tell running programs (Explorer, so new
    /// terminals get it)
    fn set_path(path: &str, kind: u32) -> io::Result<()> {
        // A PATH with %VARIABLES% in it must stay expandable
        let kind = if path.contains('%') {
            REG_EXPAND_SZ
        } else {
            kind
        };
        win::reg_set(HKEY_CURRENT_USER, ENV_KEY, "Path", path, kind)?;
        win::announce_environment();
        Ok(())
    }

    /// The script, or none if `cmd` couldn't read the path in it (cmd reads
    /// scripts in the console's code page, so only ASCII is safe; the
    /// variables are expanded in full)
    pub(super) fn script(exe: &Path, dir: &Path, home: Option<&Path>) -> Option<String> {
        let escape = |p: &Path| p.display().to_string().replace('%', "%%");
        let path = if dir.parent().is_some_and(|d| exe.parent() == Some(d)) {
            format!(r"%~dp0..\{}", escape(Path::new(exe.file_name()?)))
        } else if let Some(rest) = home.and_then(|h| exe.strip_prefix(h).ok()) {
            format!(r"%USERPROFILE%\{}", escape(rest))
        } else {
            escape(exe)
        };
        path.is_ascii().then(|| format!("@\"{path}\" %*\r\n"))
    }

    pub fn remove() -> io::Result<()> {
        let dir = bin_dir()?;
        match fs::remove_file(dir.join("libreflux.cmd")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let _ = fs::remove_dir(&dir);
        let (entry, absolute) = path_entry(&dir);
        if let Some((stored, kind)) = win::reg_raw_string(HKEY_CURRENT_USER, ENV_KEY, "Path")?
            && let Some(path) = super::without_entry(&stored, &entry, &absolute)
        {
            set_path(&path, kind)?;
        }
        Ok(())
    }
}

/// A PATH (as stored) with `entry` added at the end, or none if it's there
/// already, as `entry` or as what it expands to
#[cfg(any(windows, test))]
fn with_entry(path: &str, entry: &str, absolute: &str) -> Option<String> {
    if path
        .split(';')
        .any(|e| same_dir(e, entry) || same_dir(e, absolute))
    {
        return None;
    }
    let path = path.trim_end_matches(';');
    Some(if path.is_empty() {
        entry.to_string()
    } else {
        format!("{path};{entry}")
    })
}

/// A PATH without `entry`, or none if it isn't there
#[cfg(any(windows, test))]
fn without_entry(path: &str, entry: &str, absolute: &str) -> Option<String> {
    let all: Vec<&str> = path.split(';').collect();
    let kept: Vec<&str> = all
        .iter()
        .copied()
        .filter(|e| !same_dir(e, entry) && !same_dir(e, absolute))
        .collect();
    (kept.len() != all.len()).then(|| kept.join(";"))
}

#[cfg(any(windows, test))]
fn same_dir(a: &str, b: &str) -> bool {
    let tidy = |s: &str| s.trim().trim_end_matches('\\').to_string();
    tidy(a).eq_ignore_ascii_case(&tidy(b))
}

#[cfg(test)]
mod tests {
    #[test]
    fn edits_windows_path() {
        use super::{with_entry, without_entry};
        let entry = r"%LOCALAPPDATA%\Programs\LibreFlux\bin";
        let absolute = r"C:\Users\a\AppData\Local\Programs\LibreFlux\bin";
        let path = r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;C:\Tools;";
        let added = with_entry(path, entry, absolute).unwrap();
        assert_eq!(
            added,
            format!(r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;C:\Tools;{entry}")
        );
        assert_eq!(with_entry(&added, entry, absolute), None);
        assert_eq!(
            with_entry(
                &format!(r"{}\;C:\Tools", absolute.to_uppercase()),
                entry,
                absolute
            ),
            None
        );
        assert_eq!(with_entry("", entry, absolute).unwrap(), entry);
        assert_eq!(
            without_entry(&added, entry, absolute).unwrap(),
            r"%USERPROFILE%\AppData\Local\Microsoft\WindowsApps;C:\Tools"
        );
        assert_eq!(without_entry(path, entry, absolute), None);
    }

    #[cfg(unix)]
    #[test]
    fn links_and_unlinks() {
        use super::imp::{link, unlink};
        use std::fs;

        let tmp = std::env::temp_dir().join(format!("libreflux-cmd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let dir = tmp.join("bin");
        let (ours, other) = (tmp.join("Libre Flux.AppImage"), tmp.join("other"));
        fs::create_dir_all(&tmp).unwrap();
        fs::write(&ours, "").unwrap();
        fs::write(&other, "").unwrap();
        let (ours, other) = (ours.canonicalize().unwrap(), other.canonicalize().unwrap());
        let cmd = dir.join("libreflux");

        assert!(link(&dir, &ours, false).unwrap());
        assert_eq!(fs::read_link(&cmd).unwrap(), ours);
        assert!(!link(&dir, &ours, false).unwrap());
        // Another copy's command stays until that copy is gone, or claimed
        assert!(!link(&dir, &other, false).unwrap());
        assert!(link(&dir, &other, true).unwrap());
        assert_eq!(fs::read_link(&cmd).unwrap(), other);
        fs::remove_file(&other).unwrap();
        assert!(link(&dir, &ours, false).unwrap());
        assert_eq!(fs::read_link(&cmd).unwrap(), ours);

        unlink(&dir, &other).unwrap();
        assert!(cmd.exists(), "not the other copy's to remove");
        unlink(&dir, &ours).unwrap();
        assert!(fs::symlink_metadata(&cmd).is_err());

        // Someone else's program is never replaced or removed
        fs::write(&cmd, "mine").unwrap();
        assert!(!link(&dir, &ours, true).unwrap());
        unlink(&dir, &ours).unwrap();
        assert_eq!(fs::read_to_string(&cmd).unwrap(), "mine");
        fs::remove_dir_all(&tmp).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn adds_local_bin_to_the_shell_once() {
        use super::imp::add_to_shell_path;
        use std::fs;

        let home = std::env::temp_dir().join(format!("libreflux-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let bin = home.join(".local/bin");
        let first = if cfg!(target_os = "macos") {
            ".zshrc"
        } else {
            ".bashrc"
        };
        let second = if cfg!(target_os = "macos") {
            ".bash_profile"
        } else {
            ".zshrc"
        };

        add_to_shell_path(&home, &home.join("elsewhere")).unwrap();
        assert!(!home.join(first).exists(), "custom folders are left alone");

        fs::write(home.join(second), "alias ll='ls -l'\n").unwrap();
        add_to_shell_path(&home, &bin).unwrap();
        add_to_shell_path(&home, &bin).unwrap();
        for f in [first, second] {
            let s = fs::read_to_string(home.join(f)).unwrap();
            assert_eq!(
                s.matches("export PATH=\"$HOME/.local/bin:$PATH\"").count(),
                1
            );
        }
        assert!(
            fs::read_to_string(home.join(second))
                .unwrap()
                .starts_with("alias ll")
        );
        fs::remove_dir_all(&home).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn scripts() {
        use super::imp::script;
        use std::path::Path;

        let programs = Path::new(r"C:\Users\a\AppData\Local\Programs\LibreFlux");
        let home = Some(Path::new(r"C:\Users\a"));
        assert_eq!(
            script(&programs.join("LibreFlux.exe"), &programs.join("bin"), home).unwrap(),
            "@\"%~dp0..\\LibreFlux.exe\" %*\r\n"
        );
        assert_eq!(
            script(
                Path::new(r"C:\Users\a\Downloads\100% LibreFlux.exe"),
                &programs.join("bin"),
                home
            )
            .unwrap(),
            "@\"%USERPROFILE%\\Downloads\\100%% LibreFlux.exe\" %*\r\n"
        );
        assert!(
            script(
                Path::new(r"D:\Téléchargements\LibreFlux.exe"),
                &programs.join("bin"),
                home
            )
            .is_none()
        );
    }
}
