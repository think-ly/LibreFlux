//! The background service: a tray icon plus the loop that keeps the screen
//! at the scheduled colour

use std::fs::{self, File};
use std::io;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveTime, TimeZone};
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
use ksni::{Icon, MenuItem, ToolTip};

use crate::backend;
use crate::colour::{NEUTRAL_TEMP, kelvin_to_rgb};
use crate::config::{Config, Control, modified, runtime_dir};
use crate::schedule::{self, Reason, Target};

/// How often the loop wakes up; short, so previews from the settings window
/// feel live; each tick only stats two small files
const TICK: Duration = Duration::from_millis(150);
/// Re-assert the colour this often even if nothing changed, in case
/// something else (eg GNOME Settings) touched Night Light
const REASSERT: Duration = Duration::from_secs(60);

struct FluxTray {
    target: Target,
    enabled: bool,
    paused: bool,
    settings: Arc<Mutex<Option<Child>>>,
    quit: Arc<AtomicBool>,
}

impl ksni::Tray for FluxTray {
    fn id(&self) -> String {
        crate::APP_ID.into()
    }

    fn title(&self) -> String {
        "LibreFlux".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let dim = self.target.temp >= NEUTRAL_TEMP;
        [16, 22, 24, 32, 48, 64]
            .into_iter()
            .map(|s| sun_icon(s, self.target.temp, dim))
            .collect()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "LibreFlux".into(),
            description: status_line(&self.target),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        open_settings(&self.settings);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items: Vec<MenuItem<Self>> = vec![
            StandardItem {
                label: status_line(&self.target),
                enabled: false,
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open LibreFlux".into(),
                activate: Box::new(|t: &mut Self| open_settings(&t.settings)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            CheckmarkItem {
                label: "Enabled".into(),
                checked: self.enabled,
                activate: Box::new(|_t: &mut Self| {
                    let mut cfg = Config::load();
                    cfg.enabled = !cfg.enabled;
                    report(cfg.save());
                }),
                ..Default::default()
            }
            .into(),
        ];
        if self.paused {
            items.push(
                StandardItem {
                    label: "Resume".into(),
                    activate: Box::new(|_t: &mut Self| report(resume())),
                    ..Default::default()
                }
                .into(),
            );
        } else {
            items.push(
                SubMenu {
                    label: "Pause".into(),
                    submenu: vec![
                        StandardItem {
                            label: "For 1 hour".into(),
                            activate: Box::new(|_t: &mut Self| report(pause_for(60))),
                            ..Default::default()
                        }
                        .into(),
                        StandardItem {
                            label: "Until wake time".into(),
                            activate: Box::new(|_t: &mut Self| report(pause_until_wake())),
                            ..Default::default()
                        }
                        .into(),
                        StandardItem {
                            label: "Until I resume".into(),
                            activate: Box::new(|_t: &mut Self| report(pause_indefinitely())),
                            ..Default::default()
                        }
                        .into(),
                    ],
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| t.quit.store(true, Ordering::SeqCst)),
                ..Default::default()
            }
            .into(),
        );
        items
    }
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
    let _lock = single_instance_lock()?;
    let mut backend = backend::detect()?;

    let quit = Arc::new(AtomicBool::new(false));
    let settings: Arc<Mutex<Option<Child>>> = Arc::default();

    let mut cfg = Config::load();
    let mut control = Control::load();
    let mut target = schedule::target(&cfg, &control, Local::now());

    let tray = FluxTray {
        target,
        enabled: cfg.enabled,
        paused: control.is_paused(Local::now().timestamp()),
        settings: settings.clone(),
        quit: quit.clone(),
    };
    // The tray is optional; the schedule runs without it; Flatpak doesn't
    // allow owning the usual StatusNotifierItem bus name
    let in_flatpak = crate::desktop::packaging() == crate::desktop::Packaging::Flatpak;
    let handle = match tray.disable_dbus_name(in_flatpak).spawn() {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("libreflux: no system tray available ({e}); running without an icon");
            None
        }
    };

    install_signal_handlers();

    let (mut cfg_mtime, mut ctl_mtime) = (modified(&Config::path()), modified(&Control::path()));
    let mut last_apply = Instant::now() - REASSERT;
    let mut last_err: Option<String> = None;

    // What the tray currently shows, to avoid needless D-Bus updates
    let mut shown = (target.temp / 50, target.reason, cfg.enabled, false);

    // Quit requests from the settings window's Quit button
    let quit_seen = crate::gui::quit_marker();

    while !quit.load(Ordering::SeqCst) && !SIGNALLED.load(Ordering::SeqCst) {
        if crate::gui::quit_requested_since(quit_seen) {
            break;
        }
        let m = modified(&Config::path());
        if m != cfg_mtime {
            cfg_mtime = m;
            cfg = Config::load();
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
        }

        let paused = control.is_paused(now.timestamp());
        let want = (new_target.temp / 50, new_target.reason, cfg.enabled, paused);
        if want != shown {
            if let Some(h) = &handle {
                h.update(|t| {
                    t.target = new_target;
                    t.enabled = cfg.enabled;
                    t.paused = paused;
                });
            }
            shown = want;
        }
        target = new_target;
        std::thread::sleep(TICK);
    }

    // Close the settings window too, whoever opened it
    report(crate::gui::request_close());
    if let Some(child) = settings.lock().unwrap().as_mut() {
        let _ = child.kill();
    }
    if let Some(h) = handle {
        h.shutdown().wait();
    }
    backend.restore()
}

fn single_instance_lock() -> io::Result<File> {
    let dir = runtime_dir();
    fs::create_dir_all(&dir)?;
    let f = File::create(dir.join("libreflux.lock"))?;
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
    use std::os::unix::process::CommandExt;
    // "run" explicitly: a bare AppImage launch opens the window instead
    let spawned = Command::new(exe)
        .arg("run")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        // Its own process group, so closing the window doesn't take it along
        .process_group(0)
        .spawn();
    if let Err(e) = spawned {
        eprintln!("libreflux: couldn't start the background service: {e}");
    }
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

pub fn resume() -> io::Result<()> {
    Control::update(|c| c.paused_until = None)
}

/// Pause if running, resume if paused (for a keyboard shortcut)
pub fn toggle_pause() -> io::Result<bool> {
    let paused = Control::load().is_paused(Local::now().timestamp());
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

/// Draw a round "sun" in the current screen colour, with a darker rim so it
/// shows on light and dark panels; when no tint is active, draw a pale ring
fn sun_icon(size: i32, temp: u32, hollow: bool) -> Icon {
    let fill = kelvin_to_rgb(temp);
    let rim = if hollow {
        [200, 200, 200]
    } else {
        fill.map(|v| (v as f32 * 0.35) as u8)
    };
    let c = (size as f32 - 1.0) / 2.0;
    let radius = size as f32 * 0.42;
    let rim_width = (size as f32 * 0.1).max(1.0);
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let outer = (radius + 0.5 - d).clamp(0.0, 1.0); // anti-aliased edges
            let inner = (radius - rim_width + 0.5 - d).clamp(0.0, 1.0);
            let (rgb, alpha) = if hollow {
                (rim, outer - inner)
            } else if inner > 0.0 {
                (fill, outer)
            } else {
                (rim, outer)
            };
            data.extend_from_slice(&[(alpha * 255.0) as u8, rgb[0], rgb[1], rgb[2]]);
        }
    }
    Icon {
        width: size,
        height: size,
        data,
    }
}

// --- minimal signal handling (SIGTERM/SIGINT -> clean shutdown) ----------

static SIGNALLED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: i32) {
    SIGNALLED.store(true, Ordering::SeqCst);
}

unsafe extern "C" {
    fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
}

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
