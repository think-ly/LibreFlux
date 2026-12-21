//! The background service: a tray icon plus the loop that keeps the screen
//! at the scheduled colour

#[cfg(freedesktop)]
mod sni;
#[cfg(freedesktop)]
use sni as ui;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as ui;
#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as ui;

use std::fs::{self, File};
use std::io;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveTime, TimeZone};

use crate::backend;
use crate::config::{Config, Control, modified, runtime_dir};
use crate::gui::QuitRequest;
use crate::schedule::{self, Reason, Target};

/// How often the loop wakes up; short, so previews from the settings window
/// feel live; each tick only stats two small files
const TICK: Duration = Duration::from_millis(150);
/// Re-assert the colour this often even if nothing changed, in case
/// something else (eg GNOME Settings) touched Night Light
const REASSERT: Duration = Duration::from_secs(60);

/// What the tray icon's tooltip and menu show
#[derive(Clone, Copy, PartialEq)]
pub struct Shown {
    pub target: Target,
    pub enabled: bool,
    pub paused: bool,
}

/// What the tray's clicks and menu items can do
#[derive(Clone)]
pub struct Actions {
    settings: Arc<Mutex<Option<Child>>>,
    quit: Arc<AtomicBool>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Open,
    ToggleEnabled,
    Resume,
    PauseHour,
    PauseUntilWake,
    PauseForever,
    Quit,
}

pub enum Item {
    Label(String),
    Action(&'static str, Act),
    Check(&'static str, bool, Act),
    Sub(&'static str, Vec<Item>),
    Separator,
}

impl Actions {
    pub fn perform(&self, act: Act) {
        match act {
            Act::Open => open_settings(&self.settings),
            Act::ToggleEnabled => {
                let mut cfg = Config::load();
                cfg.enabled = !cfg.enabled;
                report(cfg.save());
                // Either way a pause no longer means anything
                report(Control::update(|c| c.paused_until = None));
            }
            Act::Resume => report(resume()),
            Act::PauseHour => report(pause_for(60)),
            Act::PauseUntilWake => report(pause_until_wake()),
            Act::PauseForever => report(pause_indefinitely()),
            Act::Quit => self.quit.store(true, Ordering::SeqCst),
        }
    }
}

/// The tray menu, the same on every platform
pub fn menu(s: &Shown) -> Vec<Item> {
    let mut items = vec![
        Item::Label(status_line(&s.target)),
        Item::Action("Open LibreFlux", Act::Open),
        Item::Separator,
        Item::Check("Enabled", s.enabled, Act::ToggleEnabled),
    ];
    if s.paused {
        items.push(Item::Action("Resume", Act::Resume));
    } else if s.enabled {
        items.push(Item::Sub(
            "Pause",
            vec![
                Item::Action("For 1 hour", Act::PauseHour),
                Item::Action("Until wake time", Act::PauseUntilWake),
                Item::Action("Until I resume", Act::PauseForever),
            ],
        ));
    }
    items.push(Item::Separator);
    items.push(Item::Action("Quit", Act::Quit));
    items
}

pub fn status_line(t: &Target) -> String {
    match t.reason {
        Reason::Disabled => "Off".into(),
        Reason::Paused => "Paused".into(),
        r => format!("{} K - {}", t.temp, r.label()),
    }
}

/// Run the tray and the colour loop until Quit; returns an error if another
/// instance is already running or no supported night light is available
pub fn run() -> io::Result<()> {
    // AppKit needs the main thread
    #[cfg(target_os = "macos")]
    return ui::run_app(serve);
    #[cfg(not(target_os = "macos"))]
    serve()
}

/// Set by `run --take-over TOKEN`: an update started this copy to take over
/// from the running one
static TAKE_OVER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn take_over(token: &str) {
    let _ = TAKE_OVER.set(token.to_string());
}

fn serve() -> io::Result<()> {
    let _lock = match TAKE_OVER.get() {
        Some(token) => lock_once_free(token)?,
        None => single_instance_lock()?,
    };
    #[cfg(windows)]
    crate::update::clean_up();
    let mut backend = backend::detect(Config::load().method)?;
    let mut described = describe(backend.as_ref());
    write_backend_name(&described);

    let quit = Arc::new(AtomicBool::new(false));
    let settings: Arc<Mutex<Option<Child>>> = Arc::default();

    let mut cfg = Config::load();
    let mut control = Control::load();
    let mut target = schedule::target(&cfg, &control, Local::now());
    // Before anything else, so taking over from an update's old version
    // leaves the colour off for as short a time as possible
    let mut applied = None;
    if target.reason != Reason::Preview && backend.apply(target.temp).is_ok() {
        applied = Some(Instant::now());
    }

    let mut shown = Shown {
        target,
        enabled: cfg.enabled,
        paused: control.is_paused(Local::now().timestamp()),
    };
    let actions = Actions {
        settings: settings.clone(),
        quit: quit.clone(),
    };
    // The tray is optional; the schedule runs without it
    let handle = ui::spawn(shown, actions);

    #[cfg(unix)]
    install_signal_handlers();

    let (mut cfg_mtime, mut ctl_mtime) = (modified(&Config::path()), modified(&Control::path()));
    let mut last_apply = applied.unwrap_or_else(|| Instant::now() - REASSERT);
    let mut last_err: Option<String> = None;
    let mut method = cfg.method;

    // Quit requests from the settings window's Quit button, `quit` and
    // updates
    let mut quit_seen = crate::gui::quit_marker();
    let mut keep_colour = false;

    while !quit.load(Ordering::SeqCst) && !SIGNALLED.load(Ordering::SeqCst) {
        match crate::gui::quit_requested_since(quit_seen) {
            // The request this copy took over from
            Some(QuitRequest::HandOver(t)) if TAKE_OVER.get() == Some(&t) => {
                quit_seen = crate::gui::quit_marker();
            }
            Some(QuitRequest::HandOver(_)) => {
                keep_colour = true;
                break;
            }
            Some(QuitRequest::Quit) => break,
            None => {}
        }
        backend.tick();
        let m = modified(&Config::path());
        if m != cfg_mtime {
            cfg_mtime = m;
            cfg = Config::load();
        }
        if cfg.method != method {
            method = cfg.method;
            switch_backend(&mut backend, method);
            last_apply = Instant::now() - REASSERT;
        }
        let m = modified(&Control::path());
        if m != ctl_mtime {
            ctl_mtime = m;
            control = Control::load();
        }

        let now = Local::now();
        let new_target = schedule::target(&cfg, &control, now);
        let reassert = last_apply.elapsed() >= REASSERT;
        if new_target != target || reassert {
            let result = if new_target.reason == Reason::Preview {
                backend.preview(Some(new_target.temp))
            } else {
                if target.reason == Reason::Preview {
                    let _ = backend.preview(None);
                }
                if reassert {
                    backend.invalidate();
                }
                backend.apply(new_target.temp)
            };
            match result {
                Ok(()) => last_err = None,
                Err(e) => {
                    let msg = e.to_string();
                    if last_err.as_deref() != Some(&msg) {
                        eprintln!("libreflux: {}: {msg}", backend.name());
                    }
                    last_err = Some(msg);
                }
            }
            last_apply = Instant::now();
            if describe(backend.as_ref()) != described {
                described = describe(backend.as_ref());
                write_backend_name(&described);
            }
        }

        let want = Shown {
            target: new_target,
            enabled: cfg.enabled,
            paused: control.is_paused(now.timestamp()),
        };
        // Only when something visible changed, to avoid needless updates
        let key = |s: &Shown| (s.target.temp / 50, s.target.reason, s.enabled, s.paused);
        if key(&want) != key(&shown) {
            if let Some(h) = &handle {
                h.update(want);
            }
            shown = want;
        }
        target = new_target;
        // Reap a settings window that has closed
        settings_running(&mut settings.lock().unwrap());
        std::thread::sleep(TICK);
    }

    // Close the settings window too, whoever opened it
    report(crate::gui::request_close());
    if let Some(child) = settings.lock().unwrap().as_mut() {
        let _ = child.kill();
    }
    if let Some(h) = handle {
        h.shutdown();
    }
    // Handing over, the colour stays for the new version to carry on with
    // (and any backup of the night light's settings, for it to restore)
    let result = if keep_colour {
        Ok(())
    } else {
        backend.restore()
    };
    let _ = fs::remove_file(backend_path());
    result
}

/// The colour method changed in the settings: hand over from the old one to
/// the new one (keeping the old one if that fails)
fn switch_backend(backend: &mut Box<dyn backend::Backend>, method: crate::config::Method) {
    // With no night light here, both methods mean gamma
    if !backend::has_night_light() {
        return;
    }
    report(backend.hand_over());
    match backend::detect(method) {
        Ok(b) => *backend = b,
        Err(e) => {
            eprintln!("libreflux: {e}");
            backend.invalidate();
        }
    }
    write_backend_name(&describe(backend.as_ref()));
}

/// In the description of a backend that can't go as warm as asked
pub const LIMITED: &str = "warmest allowed";

/// The backend's name, plus any limit on how warm it can go
fn describe(backend: &dyn backend::Backend) -> String {
    match backend.limit() {
        Some(k) => format!("{} ({LIMITED}: {k} K)", backend.name()),
        None => backend.name().to_string(),
    }
}

fn backend_path() -> std::path::PathBuf {
    runtime_dir().join("backend")
}

/// Tell the settings window how the colour is being changed
fn write_backend_name(name: &str) {
    report(crate::config::write_atomic(
        &backend_path(),
        name.as_bytes(),
    ));
}

/// How the background service is changing the colour, if it's running
pub fn backend_name() -> Option<String> {
    fs::read_to_string(backend_path()).ok()
}

/// How long a copy started to take over waits for the old one to quit
const TAKE_OVER_WITHIN: Duration = Duration::from_secs(30);

/// Wait for the running copy to quit, checking often so the colour is back
/// within milliseconds, then say so with `token`
fn lock_once_free(token: &str) -> io::Result<File> {
    let started = Instant::now();
    crate::config::write_atomic(&taking_over_path(), token.as_bytes())?;
    loop {
        match single_instance_lock() {
            Ok(lock) => {
                crate::config::write_atomic(&took_over_path(), token.as_bytes())?;
                return Ok(lock);
            }
            Err(e) if started.elapsed() > TAKE_OVER_WITHIN => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(2)),
        }
    }
}

fn taking_over_path() -> std::path::PathBuf {
    runtime_dir().join("taking-over")
}

/// Whether the copy started with `token` is ready, waiting for the running
/// one to quit
pub fn taking_over(token: &str) -> bool {
    fs::read_to_string(taking_over_path()).is_ok_and(|t| t == token)
}

fn took_over_path() -> std::path::PathBuf {
    runtime_dir().join("took-over")
}

/// Whether the copy started with `token` is now the running one
pub fn took_over(token: &str) -> bool {
    fs::read_to_string(took_over_path()).is_ok_and(|t| t == token)
}

/// Start this copy to take over from the running one as soon as it quits
pub fn start_taking_over(exe: &std::path::Path, token: &str) -> io::Result<()> {
    let mut cmd = Command::new(exe);
    cmd.args(["run", "--take-over", token])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    detached(&mut cmd).spawn().map(drop)
}

fn single_instance_lock() -> io::Result<File> {
    let dir = runtime_dir();
    fs::create_dir_all(&dir)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("libreflux.lock"))
        .map_err(|_| io::Error::other("LibreFlux is already running"))?;
    match f.try_lock() {
        Ok(()) => Ok(f),
        Err(_) => Err(io::Error::other("LibreFlux is already running")),
    }
}

/// Start the background service (tray icon + colour loop) if it isn't
/// running, eg when the settings window is opened from the app grid after
/// the user chose Quit; the service outlives whoever started it
pub fn ensure_running() {
    // The lock is free only if the service isn't running
    match single_instance_lock() {
        Ok(lock) => drop(lock),
        Err(_) => return,
    }
    let exe = crate::desktop::self_path();
    // "run" explicitly: a bare launch opens the window instead
    let mut cmd = Command::new(exe);
    cmd.arg("run")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    if let Err(e) = detached(&mut cmd).spawn() {
        eprintln!("libreflux: couldn't start the background service: {e}");
    }
}

/// Give a process its own group, so closing whatever started it doesn't take
/// it along
pub fn detached(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    #[cfg(windows)]
    {
        const DETACHED_PROCESS: u32 = 0x8;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x200;
        std::os::windows::process::CommandExt::creation_flags(
            cmd,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
        );
    }
    cmd
}

fn settings_running(slot: &mut Option<Child>) -> bool {
    match slot.as_mut().map(|c| c.try_wait()) {
        Some(Ok(None)) => true,
        _ => {
            *slot = None;
            false
        }
    }
}

fn spawn_settings() -> Option<Child> {
    let exe = crate::desktop::self_path();
    match Command::new(exe).arg("settings").spawn() {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("libreflux: couldn't open settings: {e}");
            None
        }
    }
}

/// Open the settings window, or if it's already open (ours or launched some
/// other way), centre it on the screen with the pointer and bring it forward
fn open_settings(settings: &Mutex<Option<Child>>) {
    let mut slot = settings.lock().unwrap();
    if settings_running(&mut slot) {
        report(crate::gui::request_raise());
    } else {
        // If a window launched elsewhere (eg the app grid) is open, this
        // new process just forwards the request to it and exits
        *slot = spawn_settings();
    }
}

pub fn pause_for(minutes: i64) -> io::Result<()> {
    let until = Local::now().timestamp() + minutes * 60;
    Control::update(|c| c.paused_until = Some(until))
}

pub fn pause_indefinitely() -> io::Result<()> {
    Control::update(|c| c.paused_until = Some(i64::MAX))
}

pub fn pause_until_wake() -> io::Result<()> {
    let cfg = Config::load();
    let now = Local::now();
    let wake = NaiveTime::from_hms_opt(
        (cfg.wake_time.0 / 60) as u32,
        (cfg.wake_time.0 % 60) as u32,
        0,
    )
    .unwrap_or_default();
    let mut day = now.date_naive();
    if now.time() >= wake {
        day = day.succ_opt().unwrap_or(day);
    }
    let until = Local
        .from_local_datetime(&day.and_time(wake))
        .earliest()
        .map(|t| t.timestamp())
        .unwrap_or(now.timestamp() + 8 * 3600);
    Control::update(|c| c.paused_until = Some(until))
}

/// End a pause, and turn LibreFlux back on if it was off
pub fn resume() -> io::Result<()> {
    Control::update(|c| c.paused_until = None)?;
    let mut cfg = Config::load();
    if !cfg.enabled {
        cfg.enabled = true;
        cfg.save()?;
    }
    Ok(())
}

/// Whether the background service is running
pub fn is_running() -> bool {
    single_instance_lock().is_err()
}

/// Pause if running, resume if paused, off or not running (for a keyboard
/// shortcut); returns whether it's now paused
pub fn toggle_pause() -> io::Result<bool> {
    let paused = !is_running()
        || !Config::load().enabled
        || Control::load().is_paused(Local::now().timestamp());
    if paused {
        resume()?
    } else {
        pause_indefinitely()?
    }
    Ok(!paused)
}

fn report(r: io::Result<()>) {
    if let Err(e) = r {
        eprintln!("libreflux: {e}");
    }
}

/// The logo at `size` × `size` pixels, as ARGB bytes: a warm sun with a dark
/// rim that shows on light and dark panels
pub fn logo_argb(size: i32) -> Vec<u8> {
    const FILL: [f32; 3] = [255.0, 187.0, 129.0];
    const RIM: [f32; 3] = [89.0, 65.0, 45.0];
    const SAMPLES: i32 = 4;
    let c = size as f32 / 2.0;
    let radius = size as f32 * 0.42;
    let inner_radius = radius - size as f32 * 0.1;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            // Supersample each pixel so both edges come out smooth
            let (mut fill, mut rim) = (0, 0);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = x as f32 + (sx as f32 + 0.5) / SAMPLES as f32 - c;
                    let py = y as f32 + (sy as f32 + 0.5) / SAMPLES as f32 - c;
                    let d = (px * px + py * py).sqrt();
                    if d <= inner_radius {
                        fill += 1;
                    } else if d <= radius {
                        rim += 1;
                    }
                }
            }
            let covered = fill + rim;
            let alpha = covered as f32 / (SAMPLES * SAMPLES) as f32;
            let mut px = [(alpha * 255.0).round() as u8, 0, 0, 0];
            if covered > 0 {
                for i in 0..3 {
                    let v = (FILL[i] * fill as f32 + RIM[i] * rim as f32) / covered as f32;
                    px[i + 1] = v.round() as u8;
                }
            }
            data.extend_from_slice(&px);
        }
    }
    data
}

// --- minimal signal handling (SIGTERM/SIGINT -> clean shutdown) ----------

/// Set on SIGTERM/SIGINT, or when Windows ends the session
pub static SIGNALLED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_: i32) {
    SIGNALLED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
unsafe extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

#[cfg(unix)]
fn install_signal_handlers() {
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    for sig in [SIGINT, SIGTERM] {
        // SAFETY: `on_signal` only stores to an atomic, which is signal-safe
        unsafe {
            signal(sig, on_signal);
        }
    }
}
