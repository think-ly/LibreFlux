//! "Check updates": asks GitHub which release is the latest, and replaces
//! LibreFlux with it; only ever when the user asks
//!
//! The running version downloads the new one next to itself, then starts it
//! with `upgrade`. From there the new version takes over: it moves itself into
//! the old one's place, sets up starting at login again, has the old one quit
//! and starts in its place. So a download that can't run here changes nothing

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::{desktop, gui, tray};

/// Set `LIBREFLUX_RELEASES` when building to try updates from somewhere else
const RELEASES: &str = match option_env!("LIBREFLUX_RELEASES") {
    Some(url) => url,
    None => "https://github.com/think-ly/LibreFlux/releases",
};

#[cfg(freedesktop)]
const ASSET: &str = "LibreFlux-x86_64.AppImage";
#[cfg(windows)]
const ASSET: &str = "LibreFlux.exe";
/// Not updated in place yet: the window links to the download instead
#[cfg(target_os = "macos")]
const ASSET: &str = "LibreFlux-macOS.dmg";

/// Far above any real release
const MAX_SIZE: u64 = 200 * 1024 * 1024;
/// How long the old version gets to put the colour back and quit
const QUIT_WITHIN: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub enum Check {
    Checking,
    UpToDate,
    Available(String),
    /// Percent done
    Downloading(u64),
    Installing,
    /// This is the new version, just started by the old one's update
    Updated,
    Failed(String),
}

/// Start checking in the background; the result lands in the returned slot
pub fn start() -> Arc<Mutex<Check>> {
    let slot = Arc::new(Mutex::new(Check::Checking));
    let out = slot.clone();
    std::thread::spawn(move || {
        let result = match newer_release() {
            Ok(Some(tag)) => Check::Available(tag),
            Ok(None) => Check::UpToDate,
            Err(e) => Check::Failed(e),
        };
        *out.lock().unwrap() = result;
    });
    slot
}

/// Update in the background; if it works, the new version closes this window
pub fn install(slot: Arc<Mutex<Check>>, tag: String) {
    *slot.lock().unwrap() = Check::Downloading(0);
    std::thread::spawn(move || {
        let progress = |percent| {
            *slot.lock().unwrap() = match percent {
                100 => Check::Installing,
                p => Check::Downloading(p),
            }
        };
        if let Err(e) = replace_with(&tag, progress) {
            *slot.lock().unwrap() = Check::Failed(e);
        }
    });
}

/// `libreflux update`
pub fn run() -> Result<(), String> {
    let Some(tag) = newer_release()? else {
        println!("{} is the latest version", env!("CARGO_PKG_VERSION"));
        return Ok(());
    };
    if !can_install() {
        println!("{tag} is out: {RELEASES}/latest");
        return Ok(());
    }
    println!("Updating to {tag}...");
    replace_with(&tag, |_| ())?;
    println!("Updated to {tag}");
    Ok(())
}

/// The file to replace when updating, if that's how this copy updates (not
/// when it came from a package or was built from source)
fn own_file() -> Option<PathBuf> {
    #[cfg(freedesktop)]
    let file = match desktop::packaging() {
        // The file itself rather than a link to it
        desktop::Packaging::AppImage(p) if cfg!(target_arch = "x86_64") => p.canonicalize().ok(),
        _ => None,
    };
    #[cfg(windows)]
    let file = Some(desktop::self_path());
    #[cfg(target_os = "macos")]
    let file = None;
    file
}

pub fn can_install() -> bool {
    own_file().is_some()
}

fn agent(redirects: u32) -> ureq::Agent {
    // Not yet installed the first time; ring rather than the default aws-lc,
    // which needs cmake to cross-build for Windows (its lack of post-quantum
    // key exchange doesn't matter for public downloads)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    ureq::Agent::config_builder()
        .max_redirects(redirects)
        .https_only(RELEASES.starts_with("https:"))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .user_agent(concat!("LibreFlux/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

/// The latest release's tag (eg `v0.0.3`) if it's newer than this version,
/// from where GitHub redirects the "latest release" page
fn newer_release() -> Result<Option<String>, String> {
    let response = agent(0)
        .get(format!("{RELEASES}/latest"))
        .call()
        .map_err(|e| format!("Couldn't check for updates: {e}"))?;
    let tag = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit_once("/tag/"))
        .map(|(_, tag)| tag.to_string())
        .ok_or("GitHub didn't say which release is the latest")?;
    Ok(newer(&tag, env!("CARGO_PKG_VERSION")).then_some(tag))
}

fn download(tag: &str, progress: impl Fn(u64)) -> Result<Vec<u8>, String> {
    let failed = |e: &dyn std::fmt::Display| format!("Couldn't download {tag}: {e}");
    let response = agent(10)
        .get(format!("{RELEASES}/download/{tag}/{ASSET}"))
        .call()
        .map_err(|e| failed(&e))?;
    let body = response.into_body();
    let size = body.content_length().filter(|&n| n > 0 && n <= MAX_SIZE);
    let size = size.ok_or_else(|| failed(&"its size makes no sense"))?;
    let mut reader = body.into_reader().take(size);
    let mut data = Vec::with_capacity(size as usize);
    let mut chunk = [0; 64 * 1024];
    loop {
        match reader.read(&mut chunk).map_err(|e| failed(&e))? {
            0 => break,
            n => data.extend_from_slice(&chunk[..n]),
        }
        // 100 is for once it's all here and looks right
        progress((data.len() as u64 * 100 / size).min(99));
    }
    let program = if cfg!(windows) {
        data.starts_with(b"MZ")
    } else {
        data.starts_with(b"\x7fELF")
    };
    if data.len() as u64 != size || !program {
        return Err(failed(&"the file is damaged"));
    }
    progress(100);
    Ok(data)
}

/// Download `tag` and have it take over from this version; once this returns
/// successfully, it has
fn replace_with(tag: &str, progress: impl Fn(u64)) -> Result<(), String> {
    let target = own_file().ok_or("this copy can't update itself")?;
    let data = download(tag, progress)?;
    let new = beside(&target, "new");
    let result = save_program(&new, &data, &target)
        .map_err(|e| format!("Couldn't save {}: {e}", new.display()))
        .and_then(|()| hand_over_to(&new, &target));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

/// `LibreFlux.new.exe` for `LibreFlux.exe`
fn beside(target: &Path, word: &str) -> PathBuf {
    match target.extension() {
        Some(ext) => target.with_extension(format!("{word}.{}", ext.display())),
        None => target.with_extension(word),
    }
}

/// Write a program with the same permissions as the one it will replace
fn save_program(path: &Path, data: &[u8], like: &Path) -> io::Result<()> {
    let mut f = File::create(path)?;
    f.write_all(data)?;
    f.set_permissions(fs::metadata(like)?.permissions())?;
    // On the disk before it replaces anything
    f.sync_all()
}

fn hand_over_to(new: &Path, target: &Path) -> Result<(), String> {
    let failed = |e: io::Error| format!("Couldn't start the new version: {e}");
    // A file rather than a pipe, as what the new version starts keeps it
    let log = crate::config::runtime_dir().join("update.log");
    let mut cmd = Command::new(new);
    cmd.arg("upgrade")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(File::create(&log).map_err(failed)?);
    #[cfg(freedesktop)]
    if let Some(display) = gui::WAYLAND_DISPLAY.get() {
        cmd.env("WAYLAND_DISPLAY", display);
    }
    if tray::detached(&mut cmd).status().map_err(failed)?.success() {
        return Ok(());
    }
    let why = fs::read_to_string(&log).unwrap_or_default();
    Err(match why.trim().trim_start_matches("libreflux: ") {
        "" => "Couldn't update: the new version doesn't run here".into(),
        why => format!("Couldn't update: {why}"),
    })
}

/// Run by the old version on the new one, to replace it: `target` is the old
/// version's file
pub fn upgrade(target: &Path) -> Result<(), String> {
    swap(&desktop::self_path(), target)
        .map_err(|e| format!("couldn't replace {}: {e}", target.display()))?;
    desktop::moved_to(target);
    if let Err(e) = desktop::set_up_again() {
        eprintln!("libreflux: couldn't set up starting at login again: {e}");
    }
    if let Err(e) = crate::command::ensure(true) {
        eprintln!("libreflux: couldn't set up the `libreflux` command again: {e}");
    }

    let (running, window) = (tray::is_running(), gui::is_open());
    if running {
        // Started first, the new version takes over the moment the old one
        // lets go, so the colour barely changes (and not at all from 0.0.4,
        // which leaves it as it is)
        let since = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
        let token = format!("{}-{}", std::process::id(), since.as_nanos());
        tray::start_taking_over(target, &token)
            .map_err(|e| format!("couldn't start the new version: {e}"))?;
        wait_for(|| tray::taking_over(&token)).map_err(|()| "the new version didn't start")?;
        gui::request_hand_over(&token)
            .and_then(|()| gui::request_close())
            .map_err(|e| format!("couldn't ask the old version to quit: {e}"))?;
        wait_for(|| tray::took_over(&token) && !gui::is_open())
            .map_err(|()| "the old version didn't quit; quit it to start the new one")?;
    } else {
        gui::request_close().map_err(|e| format!("couldn't close the old window: {e}"))?;
        wait_for(|| !gui::is_open()).map_err(|()| "the old window didn't close")?;
    }
    if window {
        tray::detached(Command::new(target).args(["settings", "updated"]))
            .spawn()
            .map_err(|e| format!("couldn't reopen the window: {e}"))?;
    }
    Ok(())
}

fn wait_for(done: impl Fn() -> bool) -> Result<(), ()> {
    let asked = Instant::now();
    while !done() {
        if asked.elapsed() > QUIT_WITHIN {
            return Err(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[cfg(unix)]
fn swap(new: &Path, target: &Path) -> io::Result<()> {
    // The old file lives on, unnamed, until the old version quits
    fs::rename(new, target)
}

/// A running program can't be deleted on Windows, only renamed; `clean_up`
/// deletes it
#[cfg(windows)]
fn swap(new: &Path, target: &Path) -> io::Result<()> {
    let old = beside(target, "old");
    let _ = fs::remove_file(&old);
    fs::rename(target, &old)?;
    fs::rename(new, target).inspect_err(|_| {
        let _ = fs::rename(&old, target);
    })
}

/// Delete the version an update replaced, as soon as it has exited
#[cfg(windows)]
pub fn clean_up() {
    let old = beside(&desktop::self_path(), "old");
    std::thread::spawn(move || {
        for _ in 0..30 {
            match fs::remove_file(&old) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    std::thread::sleep(Duration::from_secs(1))
                }
                _ => break,
            }
        }
    });
}

/// Open the latest release's page in the browser
pub fn open_page() {
    let page = format!("{RELEASES}/latest");
    #[cfg(unix)]
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    #[cfg(unix)]
    if let Err(e) = Command::new(opener).arg(&page).spawn() {
        eprintln!("libreflux: couldn't open {page}: {e}");
    }
    #[cfg(windows)]
    {
        use crate::win::wide;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let (verb, url) = (wide("open"), wide(&page));
        // SAFETY: nul-terminated strings; no window handle needed
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                url.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

fn numbers(version: &str) -> Vec<u64> {
    version
        .trim_start_matches('v')
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

fn newer(tag: &str, current: &str) -> bool {
    numbers(tag) > numbers(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("v0.0.3", "0.0.2"));
        assert!(newer("v0.10.0", "0.9.9"));
        assert!(!newer("v0.0.1", "0.0.1"));
        assert!(!newer("v0.0.1", "0.1.0"));
    }

    #[test]
    fn names_files_beside_the_program() {
        let new = |p: &str| beside(Path::new(p), "new").display().to_string();
        assert_eq!(new("/a/LibreFlux.AppImage"), "/a/LibreFlux.new.AppImage");
        assert_eq!(new("/a/LibreFlux"), "/a/LibreFlux.new");
    }

    #[test]
    fn swaps_files() {
        let dir = std::env::temp_dir().join(format!("libreflux-swap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (new, target) = (dir.join("a.new.exe"), dir.join("a.exe"));
        fs::write(&target, "old").unwrap();
        save_program(&new, b"new", &target).unwrap();
        swap(&new, &target).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert!(!new.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The real thing, so only on request: `cargo test -- --ignored`
    #[test]
    #[ignore = "downloads a release from GitHub"]
    fn downloads_a_release() {
        let last = std::cell::Cell::new(0);
        let data = download("v0.0.2", |p| last.set(p)).unwrap();
        assert!(data.len() > 1_000_000);
        assert_eq!(last.get(), 100);
        assert!(download("v0.0.0", |_| ()).is_err());
    }
}
