use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::Local;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Grid, Pos2, Rect, RichText, Sense, Shape, Slider,
    Stroke, Ui, Vec2, pos2, vec2,
};

use crate::colour::{MIN_TEMP, NEUTRAL_TEMP, describe, kelvin_to_rgb};
use crate::config::{
    ClockTime, Config, Control, Preview, SunsetMode, TimeFormat, modified, runtime_dir,
};
use crate::schedule::{self, Reason, Times, minute_of_day, temp_at};
use crate::screen::Native;
use crate::tray;
use crate::update::Check;

/// How long a preview stays valid if the window stops refreshing it
const PREVIEW_TTL: f64 = 2.0;
/// Focus must stay elsewhere this long before the window auto-hides
const AUTO_HIDE_AFTER: Duration = Duration::from_millis(150);
const POINT_HIT_RADIUS: f32 = 16.0;
const PLATEAU_HIT_DISTANCE: f32 = 10.0;
/// Gap between the window and the screen corner it opens in (points)
const CORNER_GAP: f32 = 8.0;
/// How often to check for "come forward" requests and for the desktop's
/// "Always on Top" being toggled
const X11_CHECK_EVERY: Duration = Duration::from_millis(300);
/// How long to keep asking the window manager to apply an always-on-top
/// change (including at startup, while the window appears)
const WM_SETTLE: Duration = Duration::from_millis(3000);
const PREVIEW_ORANGE: Color32 = Color32::from_rgb(255, 150, 40);
/// Typing must pause this long before settings are written
const SAVE_AFTER_IDLE: Duration = Duration::from_millis(500);
/// Seconds the "Saved" note stays up after the last change (the final
/// second is a fade-out)
const SAVED_SHOWN_FOR: f32 = 3.0;
/// Narrowest the graph is allowed to make the window
const GRAPH_MIN_WIDTH: f32 = 540.0;
const BACKEND_CHECK_EVERY: Duration = Duration::from_secs(1);
/// Minimum gap between preview writes while dragging
const PREVIEW_EVERY: Duration = Duration::from_millis(80);

/// `WAYLAND_DISPLAY` as it was before the window gave it up, for processes
/// that still want it
#[cfg(freedesktop)]
pub static WAYLAND_DISPLAY: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();

/// Open the settings window, in the screen corner nearest the tray icon;
/// `updated` if LibreFlux has just updated itself
pub fn run(updated: bool) -> eframe::Result {
    // Opening the window also starts the background service if needed
    // Screenshot runs skip this and the single-window lock
    let screenshot_run = std::env::var_os("LIBREFLUX_SCREENSHOT").is_some();
    if !screenshot_run {
        tray::ensure_running();
    }

    // Only one settings window: if one is open, ask it to come forward
    let lock = if screenshot_run {
        None
    } else {
        settings_lock().ok()
    };
    if !screenshot_run && lock.is_none() {
        if let Err(e) = request_raise() {
            eprintln!("libreflux: couldn't reach the open settings window: {e}");
        }
        return Ok(());
    }
    let _lock = lock;

    // Use X11 (XWayland): Wayland doesn't let apps stay on top or position
    // their own windows
    #[cfg(freedesktop)]
    if std::env::var_os("DISPLAY").is_some() {
        if let Some(d) = std::env::var_os("WAYLAND_DISPLAY") {
            let _ = WAYLAND_DISPLAY.set(d);
        }
        // SAFETY: nothing else is running yet (no other threads exist)
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }

    let cfg = Config::load();
    let mut app = SettingsApp::new();
    if updated {
        app.update = Some(Arc::new(Mutex::new(Check::Updated)));
    }
    let (size, position) = initial_geometry(&mut app);
    let mut viewport = egui::ViewportBuilder::default();
    if let Some(p) = position {
        viewport = viewport.with_position(p);
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title("LibreFlux")
            .with_app_id(crate::APP_ID)
            // Measured already; checked again once the window is up
            .with_inner_size(size)
            .with_min_inner_size([420.0, 300.0])
            .with_window_level(window_level(cfg.always_on_top))
            .with_icon(app_icon(128)),
        #[cfg(not(freedesktop))]
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "LibreFlux",
        options,
        Box::new(|cc| {
            setup_style(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

/// For development: with `LIBREFLUX_SCREENSHOT=/path/file.ppm`, save a
/// picture of the window once it has settled, then exit
fn developer_screenshot(ctx: &egui::Context) {
    let Some(path) = std::env::var_os("LIBREFLUX_SCREENSHOT") else {
        return;
    };
    ctx.request_screenshot(move |img| {
        let [w, h] = img.resolution();
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in img.pixels() {
            ppm.extend_from_slice(&[px.r(), px.g(), px.b()]);
        }
        if let Err(e) = std::fs::write(&path, ppm) {
            eprintln!("libreflux: couldn't save screenshot: {e}");
        }
        std::process::exit(0);
    });
    ctx.request_repaint();
}

/// The app icon, drawn from `assets/io.github.think_ly.LibreFlux.svg` (the same file the
/// launcher and README use): its circle's radius, fill, rim colour and rim
/// width are read from the SVG, so the two can't drift apart
fn app_icon(size: u32) -> Arc<egui::IconData> {
    const SVG: &str = include_str!("../assets/io.github.think_ly.LibreFlux.svg");
    let attr = |name: &str| -> Option<&str> {
        let circle = &SVG[SVG.find("<circle")?..];
        let start = circle.find(&format!(" {name}=\""))? + name.len() + 3;
        Some(&circle[start..start + circle[start..].find('"')?])
    };
    let num = |name: &str, default: f32| attr(name).and_then(|v| v.parse().ok()).unwrap_or(default);
    let hex = |name: &str, default: [u8; 3]| {
        attr(name)
            .and_then(|v| u32::from_str_radix(v.trim_start_matches('#'), 16).ok())
            .map_or(default, |c| [(c >> 16) as u8, (c >> 8) as u8, c as u8])
    };
    // The SVG's viewBox is 64 units wide
    let scale = size as f32 / 64.0;
    let (cx, cy) = (num("cx", 32.0) * scale, num("cy", 32.0) * scale);
    let r = num("r", 23.68) * scale;
    let half_rim = num("stroke-width", 6.4) * scale / 2.0;
    let (fill, rim) = (hex("fill", [255, 187, 129]), hex("stroke", [89, 65, 45]));

    let mut rgba = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let outer = (r + half_rim + 0.5 - d).clamp(0.0, 1.0); // anti-aliased edges
            let inner = (r - half_rim + 0.5 - d).clamp(0.0, 1.0);
            let rgb = if inner > 0.5 { fill } else { rim };
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], (outer * 255.0) as u8]);
        }
    }
    Arc::new(egui::IconData {
        rgba,
        width: size,
        height: size,
    })
}

/// The window's size and position (points), worked out before it exists so
/// that it appears straight away at its final size in the tray's corner
fn initial_geometry(app: &mut SettingsApp) -> (Vec2, Option<Pos2>) {
    let mut size = app.measure_headless();
    let Some(display) = crate::screen::Display::connect() else {
        return (size, None);
    };
    let Some(mon) = display.primary_monitor() else {
        return (size, None);
    };
    let scale = display.scale();
    let area = display.work_area(mon);
    let (l, r, t, b) = display.typical_frame_extents().unwrap_or((0, 0, 0, 0));
    // Fit on screen (frame included), in points
    let max = vec2(
        (area.width as f32 - (l + r) as f32) / scale - 2.0 * CORNER_GAP,
        (area.height as f32 - (t + b) as f32) / scale - 2.0 * CORNER_GAP,
    );
    size = size.min(max);
    app.max_size = Some(max);
    let w = size.x * scale + (l + r) as f32;
    let h = size.y * scale + (t + b) as f32;
    let corner = crate::panel::tray_corner();
    let (x, y) = crate::panel::corner_position(area, w, h, CORNER_GAP * scale, corner);
    (size, Some(pos2(x / scale, y / scale)))
}

fn window_level(on_top: bool) -> egui::WindowLevel {
    if on_top {
        egui::WindowLevel::AlwaysOnTop
    } else {
        egui::WindowLevel::Normal
    }
}

/// Held by the open settings window for as long as it's open
fn settings_lock() -> std::io::Result<std::fs::File> {
    let dir = runtime_dir();
    std::fs::create_dir_all(&dir)?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("settings.lock"))?;
    f.try_lock()
        .map_err(|_| std::io::Error::other("settings window already open"))?;
    Ok(f)
}

pub fn is_open() -> bool {
    settings_lock().is_err()
}

fn raise_path() -> std::path::PathBuf {
    runtime_dir().join("raise")
}

fn close_path() -> std::path::PathBuf {
    runtime_dir().join("close")
}

/// Ask the open settings window (if any) to close, eg on Quit
pub fn request_close() -> std::io::Result<()> {
    crate::config::write_atomic(&close_path(), unix_now().to_string().as_bytes())
}

/// Ask the open settings window to come back to its corner and to the front
pub fn request_raise() -> std::io::Result<()> {
    crate::config::write_atomic(&raise_path(), unix_now().to_string().as_bytes())
}

fn quit_path() -> std::path::PathBuf {
    runtime_dir().join("quit")
}

/// Ask the background service to quit (it then closes this window too)
pub fn request_quit() -> std::io::Result<()> {
    crate::config::write_atomic(&quit_path(), unix_now().to_string().as_bytes())
}

const HAND_OVER: &str = "hand over to";

/// Ask the background service to quit and leave the colour as it is, for the
/// service started with `token` (an update) to carry on from there; versions
/// before 0.0.4 put the colour back first, as for any quit
pub fn request_hand_over(token: &str) -> std::io::Result<()> {
    crate::config::write_atomic(&quit_path(), format!("{HAND_OVER} {token}").as_bytes())
}

pub enum QuitRequest {
    Quit,
    /// To the service started with this token
    HandOver(String),
}

pub fn quit_requested_since(seen: Option<SystemTime>) -> Option<QuitRequest> {
    let m = modified(&quit_path());
    if m.is_none() || m == seen {
        return None;
    }
    let body = std::fs::read_to_string(quit_path()).unwrap_or_default();
    Some(match body.strip_prefix(HAND_OVER) {
        Some(token) => QuitRequest::HandOver(token.trim().to_string()),
        None => QuitRequest::Quit,
    })
}

pub fn quit_marker() -> Option<SystemTime> {
    modified(&quit_path())
}

fn setup_style(ctx: &egui::Context) {
    // Just egui's usual text font, bundled here rather than with its others
    let mut fonts = egui::FontDefinitions::empty();
    fonts.font_data.insert(
        "Ubuntu-Light".into(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Ubuntu-Light.ttf"
        ))),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.insert(family, vec!["Ubuntu-Light".into()]);
    }
    ctx.set_fonts(fonts);
    ctx.set_visuals(egui::Visuals::dark());
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.slider_width = 230.0;
        s.spacing.interact_size.y = 22.0;
    });
}

struct SettingsApp {
    cfg: Config,
    saved: Config,
    cfg_mtime: Option<SystemTime>,
    previewing: bool,
    last_preview_write: Instant,
    grab: Option<Grab>,
    /// What "Auto" means on this machine
    detected_12h: bool,
    /// Frames left in which to fit the window to its contents
    sizing_frames: u8,
    /// The biggest window (points) that fits the screen's usable area
    max_size: Option<Vec2>,
    /// The update check, once the user has asked for one
    update: Option<Arc<Mutex<Check>>>,
    /// Minute of day at the graph's left edge
    graph_origin: f64,
    /// When settings were last written, for the "Saved" note
    saved_at: Option<Instant>,
    /// Last seen "come forward" request from the tray or a second launch
    raise_mtime: Option<SystemTime>,
    /// Last seen "close" request (sent when LibreFlux quits)
    close_mtime: Option<SystemTime>,
    /// The native window, for always-on-top sync and placement (`None`
    /// until tried, `Some(None)` if it isn't available)
    x11: Option<Option<Native>>,
    on_top: bool,
    /// When LibreFlux last changed it (the window manager takes a
    /// moment, so don't mistake the old state for a change by the user)
    on_top_changed_at: Option<Instant>,
    last_x11_check: Instant,
    /// Frames drawn so far (for the developer screenshot switch)
    frames: u32,
    /// Unsaved settings, when they last changed, and whether a mouse button
    /// was held (typed edits wait for a pause before saving)
    last_edit: Option<(Config, Instant, bool)>,
    /// Whether the open-time corner check has been done
    placed: bool,
    /// Whether LibreFlux starts at login (an autostart entry exists)
    autostart: bool,
    /// Auto-hide: when focus was lost, and whether the window has had focus
    unfocused_since: Option<Instant>,
    auto_hide_armed: bool,
    /// How the background service is changing the colour, re-read now and
    /// then
    backend: Option<String>,
    backend_checked: Instant,
    /// Whether the desktop has a night light (otherwise it's gamma)
    #[cfg(freedesktop)]
    night_light: bool,
    /// The user had Windows allow warmer colours from this window
    #[cfg(windows)]
    unlocked: bool,
    /// The "Restart now" popup is open
    #[cfg(windows)]
    restart_popup: bool,
    #[cfg(windows)]
    restart_error: Option<String>,
}

impl SettingsApp {
    fn new() -> Self {
        let cfg = Config::load();
        let cfg_on_top = cfg.always_on_top;
        Self {
            saved: cfg.clone(),
            cfg,
            cfg_mtime: modified(&Config::path()),
            previewing: false,
            last_preview_write: Instant::now() - PREVIEW_EVERY,
            grab: None,
            detected_12h: detect_12h(),
            sizing_frames: 10,
            max_size: None,
            update: None,
            graph_origin: 0.0,
            saved_at: None,
            raise_mtime: modified(&raise_path()),
            close_mtime: modified(&close_path()),
            x11: None,
            // Treated as just requested, so it's (re)applied once the window
            // is on screen
            on_top: cfg_on_top,
            on_top_changed_at: Some(Instant::now()),
            last_x11_check: Instant::now(),
            frames: 0,
            last_edit: None,
            placed: false,
            autostart: crate::desktop::autostart_enabled(),
            unfocused_since: None,
            auto_hide_armed: false,
            backend: tray::backend_name(),
            backend_checked: Instant::now(),
            #[cfg(freedesktop)]
            night_light: crate::backend::has_night_light(),
            #[cfg(windows)]
            unlocked: false,
            #[cfg(windows)]
            restart_popup: false,
            #[cfg(windows)]
            restart_error: None,
        }
    }

    /// Pick up changes made elsewhere (tray menu, editing the file) as long
    /// as there are no unsaved changes here
    fn reload_if_changed(&mut self) {
        let m = modified(&Config::path());
        if m != self.cfg_mtime {
            self.cfg_mtime = m;
            if self.cfg == self.saved {
                self.cfg = Config::load();
                self.saved = self.cfg.clone();
            }
        }
    }

    /// Write the settings once editing has finished: not while a mouse
    /// button is held (dragging a dot or slider), and not until typing has
    /// paused for a moment, so a drag or a typed time is a single write
    fn save_if_changed(&mut self, ctx: &egui::Context, pointer_down: bool) {
        if self.cfg == self.saved {
            return;
        }
        if self
            .last_edit
            .as_ref()
            .is_none_or(|(c, _, _)| *c != self.cfg)
        {
            self.last_edit = Some((self.cfg.clone(), Instant::now(), pointer_down));
        }
        // Mouse edits (drags, clicks) save as soon as the button is up;
        // typed edits once typing has paused
        let idle = self
            .last_edit
            .as_ref()
            .is_some_and(|(_, t, by_mouse)| *by_mouse || t.elapsed() >= SAVE_AFTER_IDLE);
        if pointer_down || !idle {
            ctx.request_repaint_after(SAVE_AFTER_IDLE);
            return;
        }
        self.cfg = self.cfg.clone().sanitised();
        match self.cfg.save() {
            Ok(()) => {
                self.saved = self.cfg.clone();
                self.cfg_mtime = modified(&Config::path());
                self.saved_at = Some(Instant::now());
                self.last_edit = None;
            }
            Err(e) => eprintln!("libreflux: couldn't save settings: {e}"),
        }
    }

    fn set_preview(&mut self, preview: Option<u32>) {
        match preview {
            Some(temp) => {
                if self.last_preview_write.elapsed() >= PREVIEW_EVERY {
                    let expires = unix_now() + PREVIEW_TTL;
                    let _ = Control::update(|c| c.preview = Some(Preview { temp, expires }));
                    self.last_preview_write = Instant::now();
                }
                self.previewing = true;
            }
            None if self.previewing => {
                let _ = Control::update(|c| c.preview = None);
                self.previewing = false;
            }
            None => {}
        }
    }
    /// Keep "Keep on top" and the desktop's "Always on Top" in step, and
    /// handle "come forward" and "close" requests
    fn manage_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.x11.is_none() {
            self.x11 = Some(Native::for_frame(frame));
        }

        // Keep on top changed (or the window just opened); repeat the request
        // until the window manager applies it
        if self.cfg.always_on_top != self.on_top {
            self.on_top = self.cfg.always_on_top;
            self.on_top_changed_at = Some(Instant::now());
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(window_level(
                self.on_top,
            )));
        }

        if self.last_x11_check.elapsed() >= X11_CHECK_EVERY {
            self.last_x11_check = Instant::now();
            if let Some(Some(x11)) = &self.x11
                && let Some(actual) = x11.always_on_top()
                && actual != self.on_top
            {
                let ours_pending = self
                    .on_top_changed_at
                    .is_some_and(|t| t.elapsed() < WM_SETTLE);
                if ours_pending {
                    // Not applied yet: ask again
                    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(window_level(
                        self.on_top,
                    )));
                } else {
                    // The desktop's own "Always on Top" was toggled: follow it
                    self.on_top = actual;
                    self.cfg.always_on_top = actual;
                }
            } else if self.x11.as_ref().is_some_and(Option::is_some) {
                // Confirmed (or nothing to do)
                self.on_top_changed_at = None;
            }
        }

        // LibreFlux was quit from the tray: close with it
        let m = modified(&close_path());
        if m != self.close_mtime {
            self.close_mtime = m;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        // Once the window is up and fitted, make sure it really is in the
        // corner (it normally already is, as it was created there)
        if !self.placed && self.sizing_frames == 0 && self.move_to_corner(ctx) {
            self.placed = true;
        }

        // Auto-hide: close when focus moves elsewhere (once the window has had
        // focus, and ignoring momentary flickers)
        match ctx.input(|i| i.viewport().focused) {
            Some(true) => {
                self.unfocused_since = None;
                self.auto_hide_armed = true;
            }
            Some(false) => {
                let updating = self.update.as_ref().is_some_and(|u| {
                    matches!(
                        *u.lock().unwrap(),
                        Check::Downloading(_) | Check::Installing
                    )
                });
                #[cfg(windows)]
                let asking = self.restart_popup;
                #[cfg(not(windows))]
                let asking = false;
                let enabled = self.cfg.auto_hide
                    && self.auto_hide_armed
                    && !updating
                    && !asking
                    && std::env::var_os("LIBREFLUX_SCREENSHOT").is_none();
                if enabled {
                    let since = *self.unfocused_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= AUTO_HIDE_AFTER {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        ctx.request_repaint_after(AUTO_HIDE_AFTER);
                    }
                }
            }
            None => {}
        }

        // Tray clicked again or launched a second time: back to the corner,
        // and to the front
        let m = modified(&raise_path());
        if m != self.raise_mtime {
            self.raise_mtime = m;
            self.move_to_corner(ctx);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    /// Move the window into the tray's corner of the primary monitor's usable
    /// area (clear of panels), with a small gap; returns false if it
    /// couldn't yet
    fn move_to_corner(&self, ctx: &egui::Context) -> bool {
        let Some(Some(x11)) = &self.x11 else {
            return false;
        };
        let Some(mon) = x11.display().primary_monitor() else {
            return false;
        };
        let area = x11.display().work_area(mon);
        let (inner, ppp) = ctx.input(|i| (i.viewport().inner_rect, i.pixels_per_point()));
        let Some(inner) = inner else { return false };
        // The window system works in pixels, egui in points
        let (l, r, t, b) = x11.frame_extents().unwrap_or((0, 0, 0, 0));
        let w = inner.width() * ppp + (l + r) as f32;
        let h = inner.height() * ppp + (t + b) as f32;
        let corner = crate::panel::tray_corner();
        let (x, y) = crate::panel::corner_position(area, w, h, CORNER_GAP * ppp, corner);
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos2(x / ppp, y / ppp)));
        true
    }

    /// Everything in the window; returns a temperature to preview, if any
    fn contents(
        &mut self,
        ui: &mut Ui,
        control: &Control,
        times: &Times,
        now: chrono::DateTime<Local>,
    ) -> Option<u32> {
        let mut preview = None;
        let mut autostart = self.autostart;
        header(ui, &mut self.cfg, &mut autostart, control, now);
        if autostart != self.autostart && !ui.is_sizing_pass() {
            match crate::desktop::set_autostart(autostart) {
                Ok(()) => self.autostart = autostart,
                Err(e) => eprintln!("libreflux: couldn't change startup setting: {e}"),
            }
        }
        ui.add_space(4.0);

        if let Some(t) = graph(
            ui,
            &mut self.cfg,
            times,
            minute_of_day(&now),
            &mut self.grab,
            &mut self.graph_origin,
        ) {
            preview = Some(t);
        }

        ui.add_space(6.0);
        section(ui, "Colour");
        if let Some(t) = colour_controls(ui, &mut self.cfg) {
            preview = Some(t);
        }

        self.method_row(ui);

        ui.add_space(6.0);
        section(ui, "Schedule");
        schedule_controls(ui, &mut self.cfg, times);

        ui.add_space(10.0);
        // "Saved" for a few seconds (fading out) after each write, otherwise
        // nothing; nothing is written mid-drag, so nothing is shown then
        let status = self
            .saved_at
            .map(|t| t.elapsed().as_secs_f32())
            .filter(|&age| age < SAVED_SHOWN_FOR)
            .map(|age| ("Saved", (SAVED_SHOWN_FOR - age).min(1.0)));
        if status.is_some() {
            ui.ctx().request_repaint();
        }
        let detected_12h = self.detected_12h;
        let mut time_format = self.cfg.time_format;
        let mut quit = false;
        let (reset, ()) = egui::Sides::new().show(
            ui,
            |ui| {
                let reset = ui.button("Reset to defaults").clicked();
                if let Some((text, alpha)) = status {
                    let colour = ui.visuals().weak_text_color().gamma_multiply(alpha);
                    ui.label(RichText::new(text).small().color(colour));
                }
                reset
            },
            |ui| {
                // Right side is laid out right-to-left, so listed in reverse
                if ui
                    .button("Quit")
                    .on_hover_text("Quit LibreFlux: stop changing the screen colour and close")
                    .clicked()
                {
                    quit = true;
                }
                ui.add_space(8.0);
                let auto = if detected_12h {
                    "Auto (12-hour)"
                } else {
                    "Auto (24-hour)"
                };
                let label = |f: TimeFormat| match f {
                    TimeFormat::Auto => auto,
                    TimeFormat::H12 => "12-hour",
                    TimeFormat::H24 => "24-hour",
                };
                egui::ComboBox::from_id_salt("time_format")
                    .selected_text(label(time_format))
                    .show_ui(ui, |ui| {
                        for f in [TimeFormat::Auto, TimeFormat::H12, TimeFormat::H24] {
                            let r = ui.selectable_value(&mut time_format, f, label(f));
                            if f == TimeFormat::Auto {
                                r.on_hover_text("Follows your desktop's clock setting and region");
                            }
                        }
                    });
                ui.label(RichText::new("Time:").weak());
                ui.add_space(8.0);
                self.update_button(ui);
            },
        );
        self.cfg.time_format = time_format;
        if quit && !ui.is_sizing_pass() {
            if let Err(e) = request_quit() {
                eprintln!("libreflux: couldn't ask the background service to quit: {e}");
            }
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if reset {
            // Keep the app's own preferences; reset the schedule
            self.cfg = Config {
                enabled: self.cfg.enabled,
                time_format,
                always_on_top: self.cfg.always_on_top,
                auto_hide: self.cfg.auto_hide,
                method: self.cfg.method,
                ..Config::default()
            };
        }
        preview
    }

    /// "Check updates", then how the check and the update itself are going
    fn update_button(&mut self, ui: &mut Ui) {
        // Not in a package from a store, which does the updating
        #[cfg(freedesktop)]
        if crate::desktop::sandboxed() {
            return;
        }
        let state = self.update.as_ref().map(|u| u.lock().unwrap().clone());
        let busy = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).weak());
            ui.ctx().request_repaint_after(Duration::from_millis(200));
            false
        };
        let check = match state {
            None => ui
                .button("Check updates")
                .on_hover_text("See if there's a newer version of LibreFlux")
                .clicked(),
            Some(Check::Checking) => busy(ui, "Checking..."),
            Some(Check::Downloading(percent)) => busy(ui, &format!("Downloading {percent}%")),
            Some(Check::Installing) => busy(ui, "Installing..."),
            Some(Check::UpToDate) => {
                ui.label(RichText::new("Up to date").weak())
                    .on_hover_text(format!(
                        "{} is the latest version",
                        env!("CARGO_PKG_VERSION")
                    ));
                false
            }
            Some(Check::Updated) => {
                ui.label(RichText::new(concat!("Updated to v", env!("CARGO_PKG_VERSION"))).weak());
                false
            }
            Some(Check::Available(tag)) if crate::update::can_install() => {
                if ui
                    .button(format!("Update to {tag}"))
                    .on_hover_text("Download the new version and restart LibreFlux")
                    .clicked()
                    && !ui.is_sizing_pass()
                    && let Some(slot) = &self.update
                {
                    crate::update::install(slot.clone(), tag);
                }
                false
            }
            Some(Check::Available(tag)) => {
                if ui
                    .link(format!("Get {tag}"))
                    .on_hover_text("A newer version is out; opens its download page")
                    .clicked()
                    && !ui.is_sizing_pass()
                {
                    crate::update::open_page();
                }
                false
            }
            Some(Check::Failed(e)) => ui.button("Try again").on_hover_text(e).clicked(),
        };
        if check && !ui.is_sizing_pass() {
            self.update = Some(crate::update::start());
        }
    }

    /// How the colour is changed: the desktop's night light or gamma (on
    /// Windows it's always gamma, so instead offer to lift its limit)
    fn method_row(&mut self, ui: &mut Ui) {
        if self.backend_checked.elapsed() >= BACKEND_CHECK_EVERY {
            self.backend_checked = Instant::now();
            self.backend = tray::backend_name();
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            #[cfg(freedesktop)]
            {
                ui.label(RichText::new("Method:").weak());
                if !self.night_light {
                    self.cfg.method = crate::config::Method::Gamma;
                }
                if self.night_light {
                    ui.selectable_value(
                        &mut self.cfg.method,
                        crate::config::Method::NightLight,
                        "Night light",
                    )
                    .on_hover_text("Use the desktop's own night light");
                } else {
                    // Dark and inert, with its reason shown straight away
                    // (egui's own tooltips wait half a second)
                    let r = ui.add(
                        egui::Button::new(
                            RichText::new("Night light").color(Color32::from_gray(100)),
                        )
                        .fill(Color32::from_gray(38))
                        .stroke(Stroke::NONE)
                        .sense(Sense::hover()),
                    );
                    if r.hovered() && !ui.is_sizing_pass() {
                        r.show_tooltip_text("This desktop has no night light");
                    }
                }
                ui.selectable_value(&mut self.cfg.method, crate::config::Method::Gamma, "Gamma")
                    .on_hover_text(
                        "Adjust the display's gamma directly instead of the desktop's night light",
                    );
            }
            #[cfg(windows)]
            if crate::backend::windows_gamma::full_range() {
                // Only while it makes a difference, unless just asked for
                let limited = self
                    .backend
                    .as_ref()
                    .is_some_and(|b| b.contains(tray::LIMITED));
                if (self.unlocked || limited)
                    && crate::backend::windows_gamma::restart_pending()
                    && ui
                        .button("Restart for warmer colours")
                        .on_hover_text("Windows allows warmer colours once it has restarted")
                        .clicked()
                    && !ui.is_sizing_pass()
                {
                    self.restart_popup = true;
                }
            } else {
                if ui
                    .button("Allow warmer colours")
                    .on_hover_text(
                        "Windows limits how warm apps can make the screen. This lifts the \
                         limit (asks for administrator permission).",
                    )
                    .clicked()
                    && !ui.is_sizing_pass()
                {
                    match crate::backend::windows_gamma::unlock_full_range() {
                        Ok(()) => {
                            self.unlocked = true;
                            self.restart_popup = true;
                            // The administrator prompt took the focus
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                        }
                        Err(e) => eprintln!("libreflux: {e}"),
                    }
                }
            }
            if let Some(name) = &self.backend {
                ui.label(RichText::new(format!("Using {name}")).weak());
            }
        });
    }

    /// The window size (points) that shows all the contents at their
    /// natural size; call at the start of the central panel
    fn measure_window(
        &mut self,
        ui: &mut Ui,
        control: &Control,
        times: &Times,
        now: chrono::DateTime<Local>,
    ) -> Vec2 {
        // Space the panel's margins take, measured before anything is added
        let margins = ui.ctx().content_rect().size() - ui.available_rect_before_wrap().size();
        // Lay out in an invisible, generously sized child that takes no
        // space in the real layout, so nothing wraps or gets squeezed
        let area = Rect::from_min_size(ui.max_rect().min, vec2(4000.0, 4000.0));
        let mut sizer = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("sizing")
                .max_rect(area)
                .sizing_pass()
                .invisible(),
        );
        let grab = self.grab;
        self.contents(&mut sizer, control, times, now);
        self.grab = grab;
        // A little spare height: text comes out slightly taller on some systems
        (sizer.min_rect().size() + margins + vec2(0.0, 10.0)).ceil()
    }

    /// Measure the window before it exists, by laying it out once in a
    /// headless egui with the same style and fonts
    fn measure_headless(&mut self) -> Vec2 {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        self.apply_time_format();
        let now = Local::now();
        let control = Control::load();
        let times = Times::for_date(&self.cfg, now.date_naive());
        let mut size = Vec2::ZERO;
        // Two passes: the first loads the fonts
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    size = self.measure_window(ui, &control, &times, now);
                });
            });
            // No renderer here, so discard the font texture uploads
            out.textures_delta.clear();
        }
        size
    }

    fn apply_time_format(&self) {
        let twelve = match self.cfg.time_format {
            TimeFormat::Auto => self.detected_12h,
            TimeFormat::H12 => true,
            TimeFormat::H24 => false,
        };
        USE_12H.store(twelve, Ordering::Relaxed);
    }

    /// For the first few frames only, resize the window to fit its contents
    /// (capped to the screen); after that the user is free to resize
    fn fit_window(
        &mut self,
        ui: &mut Ui,
        control: &Control,
        times: &Times,
        now: chrono::DateTime<Local>,
    ) {
        self.sizing_frames -= 1;
        // Finish fitting quickly rather than waiting for the next timed repaint
        ui.ctx().request_repaint();
        let window = ui.ctx().content_rect().size();
        let mut want = self.measure_window(ui, control, times, now);
        if let Some(max) = self.max_size {
            want = want.min(max);
        } else if let Some(screen) = ui.ctx().input(|i| i.viewport().monitor_size) {
            // Leave room for the top bar and window title
            want = want.min(screen - vec2(40.0, 120.0));
        }
        // Keep asking until the window really is that size: the first request
        // can arrive before the compositor has finished mapping the window
        if (window - want).abs().max_elem() > 0.5 {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::InnerSize(want));
        }
    }
}

impl Drop for SettingsApp {
    fn drop(&mut self) {
        if self.previewing {
            let _ = Control::update(|c| c.preview = None);
        }
    }
}

impl eframe::App for SettingsApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        // Keep the clock moving, and notice "come forward" requests and
        // always-on-top changes promptly
        ui.ctx().request_repaint_after(X11_CHECK_EVERY);
        self.reload_if_changed();
        self.manage_window(&ui.ctx().clone(), frame);
        self.frames += 1;
        if self.frames == 40 {
            developer_screenshot(ui.ctx());
        }

        self.apply_time_format();

        let now = Local::now();
        let control = Control::load();
        let times = Times::for_date(&self.cfg, now.date_naive());
        let mut preview: Option<u32> = None;

        egui::CentralPanel::default().show(ui, |ui| {
            if self.sizing_frames > 0 {
                self.fit_window(ui, &control, &times, now);
            }
            // A solid scroll bar, so a screen too small for everything
            // doesn't look like it cuts the bottom off
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical().show(ui, |ui| {
                preview = self.contents(ui, &control, &times, now);
            });
        });

        let pointer_down = ui.ctx().input(|i| i.pointer.any_down());
        self.set_preview(preview);
        self.save_if_changed(&ui.ctx().clone(), pointer_down);

        #[cfg(windows)]
        if self.restart_popup {
            match restart_popup(ui.ctx(), self.restart_error.as_deref()) {
                Some(Restart::Now) => {
                    self.restart_error = crate::backend::windows_gamma::restart_windows()
                        .err()
                        .map(|e| format!("Couldn't restart: {e}. Restart from the Start menu."));
                }
                Some(Restart::Later) => {
                    self.restart_popup = false;
                    self.restart_error = None;
                }
                None => {}
            }
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Restart {
    Now,
    Later,
}

/// Asks whether to restart Windows, which it needs before it allows warmer
/// colours; Escape or a click outside means later
#[cfg(any(windows, test))]
fn restart_popup(ctx: &egui::Context, error: Option<&str>) -> Option<Restart> {
    let mut answer = None;
    let popup = egui::Modal::new(egui::Id::unique("restart_popup")).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.label(
            RichText::new("Restart to allow warmer colours")
                .strong()
                .size(17.0),
        );
        ui.label(
            "Windows will let LibreFlux make the screen warmer once it has restarted. \
             Save your work in other programs first.",
        );
        if let Some(e) = error {
            ui.colored_label(PREVIEW_ORANGE, e);
        }
        ui.add_space(8.0);
        // Laid out right to left, so listed in reverse
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let size = vec2(0.0, 28.0);
            let now =
                egui::Button::new(RichText::new("Restart now").strong().color(Color32::WHITE))
                    .fill(ui.visuals().selection.bg_fill)
                    .min_size(size);
            if ui.add(now).clicked() {
                answer = Some(Restart::Now);
            }
            let later = egui::Button::new("Restart later").min_size(size);
            if ui.add(later).clicked() {
                answer = Some(Restart::Later);
            }
        });
    });
    if answer.is_none() && popup.should_close() {
        answer = Some(Restart::Later);
    }
    answer
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn to_color(kelvin: u32) -> Color32 {
    let [r, g, b] = kelvin_to_rgb(kelvin);
    Color32::from_rgb(r, g, b)
}

fn section(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).strong().size(15.0));
    ui.separator();
}

/// Big swatch with the current colour, plus on/off and pause controls
fn header(
    ui: &mut Ui,
    cfg: &mut Config,
    run_on_startup: &mut bool,
    control: &Control,
    now: chrono::DateTime<Local>,
) {
    let target = schedule::target(cfg, control, now);
    egui::Sides::new().height(HEADER_HEIGHT).show(
        ui,
        |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(46.0, 46.0), Sense::hover());
            let colour = if target.temp >= NEUTRAL_TEMP
                && target.reason != Reason::Scheduled(schedule::Phase::Day)
            {
                Color32::from_gray(90)
            } else {
                to_color(target.temp)
            };
            ui.painter().circle_filled(rect.center(), 20.0, colour);
            ui.painter().circle_stroke(
                rect.center(),
                20.0,
                Stroke::new(1.5, Color32::from_black_alpha(140)),
            );

            ui.vertical(|ui| {
                let big = match target.reason {
                    Reason::Disabled => "Off".to_string(),
                    Reason::Paused => "Paused".to_string(),
                    _ => format!("{} K", target.temp),
                };
                ui.label(RichText::new(big).size(26.0).strong());
                let sub = match target.reason {
                    Reason::Paused => match control.paused_until {
                        Some(i64::MAX) => "until you resume".to_string(),
                        Some(t) => chrono::DateTime::from_timestamp(t, 0)
                            .map(|d| {
                                format!(
                                    "until {}",
                                    fmt_minutes(minute_of_day(&d.with_timezone(&Local)))
                                )
                            })
                            .unwrap_or_default(),
                        None => String::new(),
                    },
                    Reason::Disabled => "screen colour is untouched".into(),
                    r => format!("{} - {}", r.label(), describe(target.temp)),
                };
                if target.reason == Reason::Preview {
                    // One label (not a row of two), so it's exactly as tall
                    // as the normal line and nothing below moves
                    use egui::text::{LayoutJob, TextFormat};
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let weak = ui.visuals().weak_text_color();
                    let mut job = LayoutJob::default();
                    job.append(
                        "Previewing",
                        0.0,
                        TextFormat::simple(font.clone(), PREVIEW_ORANGE),
                    );
                    job.append(
                        &format!(" - {}", describe(target.temp)),
                        0.0,
                        TextFormat::simple(font, weak),
                    );
                    ui.label(job);
                } else {
                    ui.label(RichText::new(sub).weak());
                }
            });
        },
        |ui| {
            // Right-to-left, so the checkboxes end up rightmost; fixed width:
            // a plain `vertical` would take all the free space
            let font = egui::TextStyle::Body.resolve(ui.style());
            let text_w = |t: &str| {
                ui.painter()
                    .layout_no_wrap(t.to_string(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            };
            let sp = ui.spacing();
            let box_w = sp.icon_width + sp.icon_spacing;
            // Two columns of two: Enabled / Auto-hide, Keep on top / Run on startup
            let col1 = box_w + text_w("Enabled").max(text_w("Auto-hide"));
            let col2 = box_w + text_w("Keep on top").max(text_w("Run on startup"));
            let width = (col1 + CHECKBOX_COLUMN_GAP + col2).ceil() + 2.0;
            let height = 2.0 * sp.interact_size.y + CHECKBOX_GAP;
            ui.allocate_ui_with_layout(
                vec2(width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    Grid::new("header_toggles")
                        .num_columns(2)
                        .spacing(vec2(CHECKBOX_COLUMN_GAP, CHECKBOX_GAP))
                        .show(ui, |ui| {
                            if ui.checkbox(&mut cfg.enabled, "Enabled").changed() {
                                // Either way a pause no longer means anything
                                let _ = Control::update(|c| c.paused_until = None);
                            }
                            ui.checkbox(&mut cfg.always_on_top, "Keep on top").on_hover_text(
                                "Keep this window above others. Same as the window menu's \"Always on Top\".",
                            );
                            ui.end_row();
                            ui.checkbox(&mut cfg.auto_hide, "Auto-hide")
                                .on_hover_text("Close this window when you click on something else");
                            ui.checkbox(run_on_startup, "Run on startup")
                                .on_hover_text("Start LibreFlux when you log in");
                            ui.end_row();
                        });
                },
            );
            let paused = control.is_paused(now.timestamp());
            if paused {
                if ui.button("Resume").clicked() {
                    cfg.enabled = true;
                    let _ = Control::update(|c| c.paused_until = None);
                }
            } else if ui
                .add_enabled(cfg.enabled, egui::Button::new("Pause 1 h"))
                .clicked()
            {
                let _ = tray::pause_for(60);
            }
        },
    );
}

const CHECKBOX_GAP: f32 = 2.0;
const CHECKBOX_COLUMN_GAP: f32 = 12.0;
/// Height of the header row (fits the big colour swatch and two rows of
/// checkboxes)
const HEADER_HEIGHT: f32 = 50.0;

/// Vertical position for a temperature: linear in mireds, so warm colours
/// get as much room as they deserve; neutral is at the top
fn temp_frac(kelvin: u32) -> f32 {
    let m = 1e6 / kelvin.max(1) as f32;
    let top = 1e6 / NEUTRAL_TEMP as f32;
    let bottom = 1e6 / MIN_TEMP as f32;
    ((bottom - m) / (bottom - top)).clamp(0.0, 1.0)
}

/// Inverse of [`temp_frac`], snapped to 50 K
fn frac_temp(frac: f32) -> u32 {
    let top = 1e6 / NEUTRAL_TEMP as f32;
    let bottom = 1e6 / MIN_TEMP as f32;
    let m = bottom - frac.clamp(0.0, 1.0) * (bottom - top);
    let k = (1e6 / m / 50.0).round() as u32 * 50;
    k.clamp(MIN_TEMP, NEUTRAL_TEMP)
}

/// Whether times are shown as 12-hour (set once per frame from the config)
static USE_12H: AtomicBool = AtomicBool::new(false);

fn use_12h() -> bool {
    USE_12H.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn detect_12h() -> bool {
    crate::win::locale_uses_12h()
}

#[cfg(target_os = "macos")]
fn detect_12h() -> bool {
    crate::mac::locale_uses_12h()
}

/// Does this desktop/region use a 12-hour clock? GNOME's own clock setting
/// wins (it follows the region unless the user changed it); otherwise ask the
/// locale whether its time format has an AM/PM marker
#[cfg(freedesktop)]
fn detect_12h() -> bool {
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    if let Some(v) = run(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "clock-format"],
    ) {
        if v.contains("12h") {
            return true;
        }
        if v.contains("24h") {
            return false;
        }
    }
    run("locale", &["t_fmt"])
        .is_some_and(|f| ["%r", "%I", "%l", "%p"].iter().any(|c| f.contains(c)))
}

fn fmt_minutes(m: f64) -> String {
    let m = m.rem_euclid(1440.0).round() as u32 % 1440;
    let (h, min) = (m / 60, m % 60);
    if use_12h() {
        let suffix = if h < 12 { "AM" } else { "PM" };
        let h12 = if h.is_multiple_of(12) { 12 } else { h % 12 };
        format!("{h12}:{min:02} {suffix}")
    } else {
        format!("{h:02}:{min:02}")
    }
}

/// Short hour label for the graph axis: "6a"/"6p" or "06"
fn fmt_hour(h: u32) -> String {
    if use_12h() {
        let h12 = if h.is_multiple_of(12) { 12 } else { h % 12 };
        format!("{h12}{}", if h < 12 { "a" } else { "p" })
    } else {
        format!("{h:02}")
    }
}

/// Signed difference `b - a` in minutes, wrapped into -720..720
fn minutes_between(a: f64, b: f64) -> f64 {
    (b - a + 720.0).rem_euclid(1440.0) - 720.0
}

/// Something on the graph that can be dragged
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    /// One of the six corners of the curve (index into `handles`)
    Point(usize),
    /// A flat part of the curve: daytime or night; drags its height
    Plateau(usize),
    /// Empty space: preview the colour at the pointer's time
    Scrub,
}

const POINT_NAMES: [&str; 6] = ["Wake", "Day", "Sunset", "Evening", "Wind-down", "Bedtime"];
const PLATEAU_NAMES: [&str; 2] = ["Daytime", "Night"];

/// Corners of the curve as (minute, kelvin)
fn handles(cfg: &Config, times: &Times) -> [(f64, u32); 6] {
    let b = schedule::breakpoints(cfg, times);
    [
        (b.wake, cfg.bedtime_temp),
        (b.day_start, cfg.day_temp),
        (b.sunset_start, cfg.day_temp),
        (b.evening, cfg.sunset_temp),
        (b.wind_down, cfg.wind_down_temp),
        (b.bedtime, cfg.bedtime_temp),
    ]
}

/// Flat stretches as (start minute, end minute, kelvin); they may wrap past midnight
fn plateaus(cfg: &Config, times: &Times) -> [(f64, f64, u32); 2] {
    let b = schedule::breakpoints(cfg, times);
    [
        (b.day_start, b.sunset_start, cfg.day_temp),
        (b.bedtime, b.wake, cfg.bedtime_temp),
    ]
}

/// Keep point `i`, dragged to minute `m`, between the points either side of
/// it, so points can't pass each other; the first and last points are
/// bounded by the graph's edges instead (`origin` is its left edge)
fn clamp_between_neighbours(i: usize, m: f64, pts: &[(f64, u32)], origin: f64) -> f64 {
    let rel = |x: f64| (x - origin).rem_euclid(1440.0);
    let lo = if i == 0 { 0.0 } else { rel(pts[i - 1].0) };
    let hi = if i + 1 == pts.len() {
        1435.0
    } else {
        rel(pts[i + 1].0)
    };
    (origin + rel(m).clamp(lo, hi.max(lo))).rem_euclid(1440.0)
}

fn in_span(m: f64, start: f64, end: f64) -> bool {
    let len = (end - start).rem_euclid(1440.0);
    len > 0.0 && (m - start).rem_euclid(1440.0) <= len
}

/// Apply a drag of `grab` to the settings; `m` is the pointer's minute
/// (snapped), `k` its temperature (snapped)
fn apply_drag(cfg: &mut Config, times: &Times, grab: Grab, m: f64, k: u32) {
    let clamp_fade = |v: f64| v.round().clamp(0.0, 360.0) as u16;
    let at = |m: f64| ClockTime((m.rem_euclid(1440.0).round() as u16) % 1440);
    match grab {
        Grab::Point(0) => {
            cfg.wake_time = at(m);
            cfg.bedtime_temp = k;
        }
        Grab::Point(1) => {
            cfg.wake_fade_min = clamp_fade(minutes_between(times.wake, m));
            cfg.day_temp = k.max(2500);
        }
        Grab::Point(2) => {
            match times.real_sunset {
                // With a location the sun sets the time, so dragging
                // changes how long before sunset the fade starts
                Some(real) => {
                    cfg.sunset_lead_min = minutes_between(m, real).round().clamp(0.0, 360.0) as u16
                }
                None => cfg.sunset_time = at(m),
            }
            cfg.day_temp = k.max(2500);
        }
        Grab::Point(3) => {
            cfg.sunset_fade_min = clamp_fade(minutes_between(times.sunset, m));
            cfg.sunset_temp = k;
        }
        Grab::Point(4) => {
            cfg.wind_down_time = at(m);
            cfg.wind_down_temp = k;
        }
        Grab::Point(_) => {
            cfg.bedtime = at(m);
            cfg.bedtime_temp = k;
        }
        Grab::Plateau(0) => cfg.day_temp = k.max(2500),
        Grab::Plateau(_) => cfg.bedtime_temp = k,
        Grab::Scrub => {}
    }
}

/// The 24-hour curve, with draggable corners and flat sections
/// Returns a temperature to preview while something is being dragged
/// How far a label that would collide with another moves down
const LABEL_ROW: f32 = 13.0;

/// The wake / sunset / bedtime labels along the top of the graph, as (left
/// edge, text, row): each centred over its line but kept inside the graph,
/// and moved down a row if it would run into one before it
fn top_labels(
    painter: &egui::Painter,
    rect: Rect,
    pts: &[(f64, u32); 6],
    x_of: impl Fn(f64) -> f32,
) -> Vec<(f32, Arc<egui::Galley>, usize)> {
    const GAP: f32 = 8.0;
    let mut out: Vec<(f32, Arc<egui::Galley>, usize)> = Vec::new();
    let mut placed: Vec<(f32, f32, usize)> = Vec::new();
    for (name, i) in [("wake", 0), ("sunset colors", 2), ("bedtime", 5)] {
        let galley = painter.layout_no_wrap(
            format!("{name} {}", fmt_minutes(pts[i].0)),
            FontId::proportional(11.0),
            Color32::from_gray(170),
        );
        let w = galley.size().x;
        let left = (x_of(pts[i].0) - w / 2.0).clamp(
            rect.left() + 6.0,
            (rect.right() - 6.0 - w).max(rect.left() + 6.0),
        );
        let clashes = |row: usize| {
            placed
                .iter()
                .any(|&(l, r, pr)| pr == row && left < r + GAP && l < left + w + GAP)
        };
        let row = (0..).find(|&row| !clashes(row)).unwrap_or(0);
        placed.push((left, left + w, row));
        out.push((left, galley, row));
    }
    out
}

fn graph(
    ui: &mut Ui,
    cfg: &mut Config,
    times: &Times,
    now_min: f64,
    grab: &mut Option<Grab>,
    origin: &mut f64,
) -> Option<u32> {
    // The graph stretches to the window; when measuring, ask for a sensible minimum
    let width = if ui.is_sizing_pass() {
        GRAPH_MIN_WIDTH
    } else {
        ui.available_width()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 210.0), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_gray(22));

    // The graph starts an hour before wake time so the day reads left to
    // right; frozen while dragging so points stop at the edges
    if grab.is_none() {
        *origin = (((times.wake - 60.0) / 60.0).floor() * 60.0).rem_euclid(1440.0);
    }
    let origin = *origin;
    let (plot_left, plot_width) = (rect.left() + 12.0, rect.width() - 24.0);
    let x_of =
        |min: f64| plot_left + ((min - origin).rem_euclid(1440.0) / 1440.0) as f32 * plot_width;
    // Room for a second row of labels at the top when they'd collide
    let two_rows = top_labels(&painter, rect, &handles(cfg, times), x_of)
        .iter()
        .any(|&(_, _, row)| row > 0);
    let top = if two_rows { 24.0 + LABEL_ROW } else { 24.0 };
    let plot = Rect::from_min_max(rect.min + vec2(12.0, top), rect.max - vec2(12.0, 22.0));
    // Pointer x to minute of day; capped 5 minutes short of the right edge,
    // which is the same moment as the left edge
    let min_of = |x: f32| {
        let frac = ((x - plot.left()) / plot.width()).clamp(0.0, 1435.0 / 1440.0) as f64;
        (origin + frac * 1440.0).rem_euclid(1440.0)
    };
    let y_of = |k: u32| plot.bottom() - temp_frac(k) * plot.height();
    let k_of = |y: f32| frac_temp((plot.bottom() - y) / plot.height());
    let snap5 = |m: f64| (m / 5.0).round() * 5.0;

    // --- what is under the pointer? -------------------------------------
    let pointer = resp.hover_pos().or(resp.interact_pointer_pos());
    let pts = handles(cfg, times);
    let target_at = |p: Pos2| {
        let near_point = pts
            .iter()
            .enumerate()
            .map(|(i, &(m, k))| (i, pos2(x_of(m), y_of(k)).distance(p)))
            .filter(|&(_, d)| d <= POINT_HIT_RADIUS)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| Grab::Point(i));
        let near_plateau = || {
            plateaus(cfg, times)
                .iter()
                .position(|&(a, b, k)| {
                    in_span(min_of(p.x), a, b) && (y_of(k) - p.y).abs() <= PLATEAU_HIT_DISTANCE
                })
                .map(Grab::Plateau)
        };
        near_point.or_else(near_plateau).unwrap_or(Grab::Scrub)
    };
    let hovered: Option<Grab> = pointer.map(target_at);

    // --- dragging -------------------------------------------------------
    // Decide what's grabbed from where the button went down, as soon as it
    // does: waiting for egui's drag threshold lets the pointer drift off a
    // dot first; the offset keeps the dot from jumping to the pointer
    let offset_id = resp.id.with("grab_offset");
    let (pressed, press_origin, down) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.press_origin(),
            i.pointer.primary_down(),
        )
    });
    if pressed && let Some(origin_pos) = press_origin.filter(|p| rect.contains(*p)) {
        let g = target_at(origin_pos);
        let offset = match g {
            Grab::Point(i) => pos2(x_of(pts[i].0), y_of(pts[i].1)) - origin_pos,
            _ => Vec2::ZERO,
        };
        *grab = Some(g);
        ui.data_mut(|d| d.insert_temp(offset_id, offset));
    }
    if !down {
        *grab = None;
    }
    // Nothing changes until the pointer has actually moved
    let moved = match (press_origin, pointer) {
        (Some(o), Some(p)) => o.distance(p) >= 2.0,
        _ => false,
    };
    let offset: Vec2 = ui.data(|d| d.get_temp(offset_id)).unwrap_or_default();
    let mut preview = None;
    if let (Some(g), Some(p)) = (*grab, pointer.map(|p| p + offset))
        && (moved || g == Grab::Scrub)
    {
        let mut m = snap5(min_of(p.x));
        if let Grab::Point(i) = g {
            m = clamp_between_neighbours(i, m, &pts, origin);
        }
        let k = k_of(p.y);
        apply_drag(cfg, times, g, m, k);
        preview = Some(match g {
            Grab::Scrub => temp_at(cfg, times, min_of(p.x)).0,
            _ => k,
        });
    } else if resp.is_pointer_button_down_on() {
        // Pressed but not yet dragging: preview the time under the pointer
        if let Some(p) = pointer {
            preview = Some(temp_at(cfg, times, min_of(p.x)).0);
        }
    }

    // Cursor feedback
    let active = grab.or(hovered);
    match active {
        Some(Grab::Point(_)) => ui.ctx().set_cursor_icon(if grab.is_some() {
            egui::CursorIcon::Grabbing
        } else {
            egui::CursorIcon::Grab
        }),
        Some(Grab::Plateau(_)) => ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical),
        _ => {}
    }

    // Recompute after any drag so the drawing matches the new settings
    let times = &Times::for_date(cfg, Local::now().date_naive());
    let pts = handles(cfg, times);

    // --- drawing --------------------------------------------------------
    let grid = Stroke::new(1.0, Color32::from_white_alpha(14));
    let label_font = FontId::proportional(11.0);
    // Lines every 3 hours, on hours divisible by 3
    let first = (origin / 180.0).ceil() * 180.0;
    for i in 0..8 {
        let m = first + i as f64 * 180.0;
        if m - origin >= 1440.0 {
            break;
        }
        let x = plot.left() + ((m - origin) / 1440.0) as f32 * plot.width();
        painter.vline(x, plot.y_range(), grid);
        painter.text(
            pos2(x + 2.0, rect.bottom() - 4.0),
            Align2::LEFT_BOTTOM,
            fmt_hour((m / 60.0) as u32 % 24),
            label_font.clone(),
            Color32::from_gray(130),
        );
    }

    // Filled area: one thin column per couple of pixels, each in its colour
    let step = 2.0;
    let mut x = plot.left();
    let mut curve = Vec::new();
    while x <= plot.right() {
        let (k, _) = temp_at(cfg, times, min_of(x));
        let y = y_of(k);
        painter.line_segment(
            [pos2(x, y), pos2(x, plot.bottom())],
            Stroke::new(step + 0.4, to_color(k).gamma_multiply(0.75)),
        );
        curve.push(pos2(x, y));
        x += step;
    }
    painter.add(Shape::line(
        curve,
        Stroke::new(2.0, Color32::from_white_alpha(200)),
    ));

    // Highlight the plateau being hovered or dragged
    if let Some(Grab::Plateau(i)) = active {
        let (a, b, k) = plateaus(cfg, times)[i];
        let y = y_of(k);
        let hl = Stroke::new(4.0, Color32::from_white_alpha(120));
        let (xa, xb) = (x_of(a), x_of(b));
        if xa <= xb {
            painter.hline(xa..=xb, y, hl);
        } else {
            painter.hline(xa..=plot.right(), y, hl);
            painter.hline(plot.left()..=xb, y, hl);
        }
    }

    // Labels for wake / sunset / bedtime along the top
    for i in [0, 2, 5] {
        painter.vline(
            x_of(pts[i].0),
            plot.y_range(),
            Stroke::new(1.0, Color32::from_white_alpha(30)),
        );
    }
    for (left, galley, row) in top_labels(&painter, rect, &pts, x_of) {
        painter.galley(
            pos2(left, rect.top() + 5.0 + row as f32 * LABEL_ROW),
            galley,
            Color32::from_gray(170),
        );
    }

    // Now marker
    let (now_k, _) = temp_at(cfg, times, now_min);
    let nx = x_of(now_min);
    painter.vline(
        nx,
        plot.y_range(),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 220, 120, 160)),
    );
    painter.circle_filled(pos2(nx, y_of(now_k)), 3.5, Color32::from_rgb(255, 220, 120));

    // "now HH:MM" tag at the foot of the line, over the hour labels (which it
    // covers, so the two never clash), kept inside the graph's edges
    let amber = Color32::from_rgb(255, 220, 120);
    let galley = painter.layout_no_wrap(
        format!("now {}", fmt_minutes(now_min)),
        FontId::proportional(11.0),
        Color32::from_gray(20),
    );
    let size = galley.size() + vec2(10.0, 4.0);
    let x0 = (nx - size.x / 2.0).clamp(rect.left() + 2.0, rect.right() - 2.0 - size.x);
    let tag = Rect::from_min_size(pos2(x0, rect.bottom() - size.y - 2.0), size);
    painter.vline(nx, plot.bottom()..=tag.top(), Stroke::new(1.0, amber));
    painter.rect_filled(tag, CornerRadius::same(4), amber);
    painter.galley(tag.min + vec2(5.0, 2.0), galley, Color32::from_gray(20));

    for (i, &(m, k)) in pts.iter().enumerate() {
        let c = pos2(x_of(m), y_of(k));
        let hot = active == Some(Grab::Point(i));
        let r = if hot { 7.0 } else { 5.0 };
        painter.circle_filled(c, r, to_color(k));
        painter.circle_stroke(
            c,
            r,
            Stroke::new(if hot { 2.0 } else { 1.5 }, Color32::WHITE),
        );
    }

    // Mouse-over guide line and read-out
    if let Some(p) = pointer {
        let (text, gx) = match active {
            Some(Grab::Point(i)) => {
                let (m, k) = pts[i];
                (
                    format!("{}  {}  -  {} K", POINT_NAMES[i], fmt_minutes(m), k),
                    x_of(m),
                )
            }
            Some(Grab::Plateau(i)) => {
                let k = plateaus(cfg, times)[i].2;
                (
                    format!("{}  -  {} K  ({})", PLATEAU_NAMES[i], k, describe(k)),
                    p.x,
                )
            }
            _ => {
                let m = min_of(p.x);
                let (k, phase) = temp_at(cfg, times, m);
                (
                    format!("{}  -  {} K  -  {}", fmt_minutes(m), k, phase.label()),
                    p.x,
                )
            }
        };
        let gx = gx.clamp(plot.left(), plot.right());
        painter.vline(
            gx,
            plot.y_range(),
            Stroke::new(1.0, Color32::from_white_alpha(150)),
        );
        let m = min_of(gx);
        let gy = y_of(temp_at(cfg, times, m).0);
        if !matches!(active, Some(Grab::Point(_))) {
            painter.circle_filled(pos2(gx, gy), 4.0, Color32::WHITE);
        }

        // Read-out box, kept inside the graph
        let galley = painter.layout_no_wrap(text, FontId::proportional(12.0), Color32::WHITE);
        let size = galley.size() + vec2(12.0, 6.0);
        let mut x0 = gx + 8.0;
        if x0 + size.x > plot.right() {
            x0 = gx - 8.0 - size.x;
        }
        let y0 = (p.y - size.y - 10.0).clamp(plot.top(), plot.bottom() - size.y);
        let bx = Rect::from_min_size(pos2(x0, y0), size);
        painter.rect_filled(bx, CornerRadius::same(4), Color32::from_black_alpha(200));
        painter.galley(bx.min + vec2(6.0, 3.0), galley, Color32::WHITE);
    }

    preview
}

/// One row: swatch, name, slider, description; returns the value while
/// the slider is being dragged, for previewing
fn temp_row(ui: &mut Ui, name: &str, value: &mut u32, min: u32) -> Option<u32> {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(4), to_color(*value));
    ui.label(name);
    let resp = ui.add(
        Slider::new(value, min..=NEUTRAL_TEMP)
            .step_by(50.0)
            .suffix(" K"),
    );
    ui.label(RichText::new(describe(*value)).weak());
    ui.end_row();
    resp.dragged().then_some(*value)
}

fn colour_controls(ui: &mut Ui, cfg: &mut Config) -> Option<u32> {
    let mut preview = None;
    Grid::new("colours")
        .num_columns(4)
        .spacing(vec2(10.0, 10.0))
        .show(ui, |ui| {
            preview = preview.or(temp_row(ui, "Daytime", &mut cfg.day_temp, 2500));
            preview = preview.or(temp_row(ui, "Sunset", &mut cfg.sunset_temp, MIN_TEMP));
            preview = preview.or(temp_row(ui, "Wind-down", &mut cfg.wind_down_temp, MIN_TEMP));
            preview = preview.or(temp_row(ui, "Bedtime", &mut cfg.bedtime_temp, MIN_TEMP));
        });
    preview
}

fn time_edit(ui: &mut Ui, t: &mut ClockTime) {
    let mut m = t.0 as f64;
    ui.add(
        egui::DragValue::new(&mut m)
            .range(0.0..=1439.0)
            .speed(1.0)
            .custom_formatter(|v, _| fmt_minutes(v))
            .custom_parser(|s| ClockTime::parse(s).map(|c| c.0 as f64)),
    )
    .on_hover_text("Drag, or click and type a time like 19:30 or 7:30 pm");
    t.0 = m.round() as u16;
}

/// US ZIP code box; typing a known five-digit code fills in the latitude
/// and longitude next to it
fn zip_edit(ui: &mut Ui, cfg: &mut Config) {
    let resp = ui.add(
        egui::TextEdit::singleline(&mut cfg.zip_code)
            .hint_text("ZIP")
            .char_limit(5)
            .desired_width(64.0)
            .min_size(vec2(0.0, ui.spacing().interact_size.y))
            .align(Align2::LEFT_CENTER),
    );
    if resp.changed() {
        cfg.zip_code.retain(|c| c.is_ascii_digit());
        if let Some((lat, lon)) = crate::zip::lookup(&cfg.zip_code) {
            cfg.latitude = lat;
            cfg.longitude = lon;
        }
    }
    resp.on_hover_text("US ZIP code; fills in latitude and longitude");
}

/// Latitude or longitude box; exactly 0 (the "not set" default) shows just
/// the label, but is still 0 underneath and can be dragged or typed over as
/// usual
fn coordinate_edit(ui: &mut Ui, value: &mut f64, limit: f64, prefix: &str) {
    ui.add(
        egui::DragValue::new(value)
            .range(-limit..=limit)
            .speed(0.05)
            .prefix(prefix)
            .custom_formatter(|v, _| fmt_coordinate(v))
            .custom_parser(|s| match s.trim() {
                "?" | "" => Some(0.0),
                t => t.parse().ok(),
            }),
    );
}

fn fmt_coordinate(v: f64) -> String {
    if v == 0.0 {
        return String::new();
    }
    // Up to 3 decimals, without trailing zeros
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn minutes_edit(ui: &mut Ui, v: &mut u16) {
    ui.add(
        egui::DragValue::new(v)
            .range(0..=360)
            .speed(1.0)
            .suffix(" min"),
    );
}

fn schedule_controls(ui: &mut Ui, cfg: &mut Config, times: &Times) {
    Grid::new("schedule")
        .num_columns(2)
        .spacing(vec2(14.0, 10.0))
        .show(ui, |ui| {
            ui.label("Wake up");
            ui.horizontal(|ui| {
                time_edit(ui, &mut cfg.wake_time);
                ui.label(RichText::new("fade back to daytime over").weak());
                minutes_edit(ui, &mut cfg.wake_fade_min);
            });
            ui.end_row();

            // Grid cells are vertically centred; match the height of the
            // controls (from last frame) and lay out from the top
            let block_id = ui.scope_id().with("sunset_block_height");
            let block_h: f32 = ui.data(|d| d.get_temp(block_id)).unwrap_or(0.0);
            ui.allocate_ui_with_layout(
                vec2(0.0, block_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    ui.label("Sunset");
                    if let (SunsetMode::Location, Some(real)) = (cfg.sunset_mode, times.real_sunset)
                    {
                        ui.label(
                            RichText::new(format!("Calculated: {}", fmt_minutes(real)))
                                .small()
                                .weak(),
                        );
                    }
                },
            );
            let block = ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.radio_value(&mut cfg.sunset_mode, SunsetMode::Fixed, "At");
                    ui.add_enabled_ui(cfg.sunset_mode == SunsetMode::Fixed, |ui| {
                        time_edit(ui, &mut cfg.sunset_time);
                    });
                });
                ui.horizontal(|ui| {
                    ui.radio_value(&mut cfg.sunset_mode, SunsetMode::Location, "From location");
                    ui.add_enabled_ui(cfg.sunset_mode == SunsetMode::Location, |ui| {
                        zip_edit(ui, cfg);
                        coordinate_edit(ui, &mut cfg.latitude, 90.0, "lat ");
                        coordinate_edit(ui, &mut cfg.longitude, 180.0, "lon ");
                    });
                });
                if cfg.sunset_mode == SunsetMode::Location {
                    let zip = cfg.zip_code.trim();
                    if zip.len() == 5 && crate::zip::lookup(zip).is_none() {
                        ui.label(
                            RichText::new(
                                "ZIP code not found; enter latitude and longitude instead.",
                            )
                            .small()
                            .color(ui.visuals().warn_fg_color),
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("start").weak());
                        minutes_edit(ui, &mut cfg.sunset_lead_min);
                        ui.label(RichText::new("before the sun sets").weak());
                    });
                    // Only a real location without a sunset (eg polar night) gets a
                    // note; an unset one just shows empty boxes
                    if times.real_sunset.is_none() && cfg.location_set() {
                        ui.label(
                            RichText::new(
                                "No sunset today at this location; using the fixed time.",
                            )
                            .small()
                            .weak(),
                        );
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new("fade to sunset colour over").weak());
                    minutes_edit(ui, &mut cfg.sunset_fade_min);
                });
            });
            let h = block.response.rect.height();
            if (h - block_h).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(block_id, h));
                ui.ctx().request_repaint();
            }
            ui.end_row();

            ui.label("Wind down");
            ui.horizontal(|ui| {
                time_edit(ui, &mut cfg.wind_down_time);
                ui.label(RichText::new("reach wind-down colour").weak());
            });
            ui.end_row();

            ui.label("Bedtime");
            ui.horizontal(|ui| {
                time_edit(ui, &mut cfg.bedtime);
                ui.label(RichText::new("reach bedtime colour").weak());
            });
            ui.end_row();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn times(cfg: &Config) -> Times {
        Times::for_date(cfg, chrono::NaiveDate::from_ymd_opt(2026, 6, 1).unwrap())
    }

    /// Height of the header when laid out headlessly
    fn header_height(control: &Control) -> f32 {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let mut height = 0.0;
        let now = Local::now();
        // Two passes: the first loads fonts
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut cfg = Config::default();
                let r = ui.scope(|ui| header(ui, &mut cfg, &mut true, control, now));
                height = r.response.rect.height();
            });
            // No renderer here, so discard the font texture uploads
            out.textures_delta.clear();
        }
        height
    }

    #[test]
    fn window_icon_matches_the_svg() {
        let icon = app_icon(64);
        let px = |x: usize, y: usize| {
            let i = (y * 64 + x) * 4;
            [
                icon.rgba[i],
                icon.rgba[i + 1],
                icon.rgba[i + 2],
                icon.rgba[i + 3],
            ]
        };
        assert_eq!(
            px(32, 32),
            [0xff, 0xbb, 0x81, 255],
            "centre is the SVG's fill"
        );
        assert_eq!(
            px(32, 32 - 25),
            [0x59, 0x41, 0x2d, 255],
            "rim is the SVG's stroke"
        );
        assert_eq!(px(0, 0)[3], 0, "corners are transparent");
    }

    /// Drive the graph headlessly with a sequence of pointer events, one
    /// frame each; returns the settings afterwards and the graph's rect
    fn drag_on_graph(cfg: &mut Config, frames: &[Vec<egui::Event>]) -> Rect {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let t = times(cfg);
        let (mut grab, mut origin, mut rect) = (None, 0.0, Rect::NOTHING);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(700.0, 400.0));
        // Two frames to load fonts and lay out, then the events
        let mut all: Vec<Vec<egui::Event>> = vec![vec![], vec![]];
        all.extend_from_slice(frames);
        for events in all {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let top = ui.max_rect().min;
                graph(ui, cfg, &t, 12.0 * 60.0, &mut grab, &mut origin);
                rect = Rect::from_min_size(top, vec2(ui.min_rect().width(), 210.0));
            });
            out.textures_delta.clear();
        }
        rect
    }

    fn press(p: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }
    }

    /// Screen position of minute `m` / temperature `k` in a graph at `rect`
    /// (mirrors the mapping in `graph`)
    fn graph_pos(rect: Rect, cfg: &Config, m: f64, k: u32) -> Pos2 {
        let plot = Rect::from_min_max(rect.min + vec2(12.0, 24.0), rect.max - vec2(12.0, 22.0));
        let origin = (((cfg.wake_time.minutes() - 60.0) / 60.0).floor() * 60.0).rem_euclid(1440.0);
        let x = plot.left() + (((m - origin).rem_euclid(1440.0)) / 1440.0) as f32 * plot.width();
        pos2(x, plot.bottom() - temp_frac(k) * plot.height())
    }

    /// Open the restart popup, click on `text` (if it's there) and return the
    /// popup's answer
    fn click_in_restart_popup(text: &str) -> Option<Restart> {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let (mut at, mut answer) = (Pos2::ZERO, None);
        // Two frames to load fonts and lay out, then press and release
        for pressed in [None, None, Some(true), Some(false)] {
            let click = |p| vec![egui::Event::PointerMoved(at), press(at, p)];
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 800.0))),
                events: pressed.map_or_else(Vec::new, click),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                answer = restart_popup(ui.ctx(), None);
            });
            for s in &out.shapes {
                if let egui::Shape::Text(t) = &s.shape
                    && t.galley.text() == text
                {
                    at = t.visual_bounding_rect().center();
                }
            }
            out.textures_delta.clear();
        }
        answer
    }

    #[test]
    fn restart_popup_answers() {
        assert_eq!(click_in_restart_popup("Restart now"), Some(Restart::Now));
        assert_eq!(
            click_in_restart_popup("Restart later"),
            Some(Restart::Later)
        );
        let title = "Restart to allow warmer colours";
        assert_eq!(click_in_restart_popup(title), None);
        // In the window's corner, outside the popup
        assert_eq!(click_in_restart_popup("not there"), Some(Restart::Later));
    }

    #[test]
    fn dragging_a_dot_starts_where_the_button_went_down() {
        let mut cfg = Config::default(); // sunset dot at 19:00, daytime 6500 K
        let rect = drag_on_graph(&mut cfg.clone(), &[]);
        let dot = graph_pos(rect, &cfg, 19.0 * 60.0, cfg.day_temp);
        // Press 12 points off the dot (inside the hit radius), then move
        // right by about an hour's width in steps
        let start = dot + vec2(-8.0, 9.0);
        let hour = (rect.width() - 24.0) / 24.0;
        let mut frames = vec![
            vec![egui::Event::PointerMoved(start)],
            vec![press(start, true)],
        ];
        for step in 1..=4 {
            frames.push(vec![egui::Event::PointerMoved(
                start + vec2(hour * step as f32 / 4.0, 0.0),
            )]);
        }
        frames.push(vec![press(start + vec2(hour, 0.0), false)]);
        drag_on_graph(&mut cfg, &frames);
        let moved = cfg.sunset_time.minutes() - 19.0 * 60.0;
        assert!(
            (50.0..=70.0).contains(&moved),
            "sunset moved {moved} min, expected about 60"
        );
    }

    #[test]
    fn clicking_a_dot_without_moving_changes_nothing() {
        let mut cfg = Config::default();
        let before = cfg.clone();
        let rect = drag_on_graph(&mut cfg.clone(), &[]);
        let dot = graph_pos(rect, &cfg, 19.0 * 60.0, cfg.day_temp) + vec2(6.0, 6.0);
        drag_on_graph(
            &mut cfg,
            &[
                vec![egui::Event::PointerMoved(dot)],
                vec![press(dot, true)],
                vec![press(dot, false)],
            ],
        );
        assert_eq!(cfg, before);
    }

    #[test]
    fn pressing_empty_space_never_moves_a_dot() {
        let mut cfg = Config::default();
        let before = cfg.clone();
        let rect = drag_on_graph(&mut cfg.clone(), &[]);
        // Mid-afternoon, low down: far from any dot or flat section
        let p = graph_pos(rect, &cfg, 15.0 * 60.0, 1500);
        drag_on_graph(
            &mut cfg,
            &[
                vec![egui::Event::PointerMoved(p)],
                vec![press(p, true)],
                vec![egui::Event::PointerMoved(p + vec2(40.0, -30.0))],
                vec![press(p + vec2(40.0, -30.0), false)],
            ],
        );
        assert_eq!(cfg, before);
    }

    #[test]
    fn header_measures_its_natural_width() {
        // Measured the way the window fits itself: in a huge invisible area
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let mut width = 0.0;
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let area = Rect::from_min_size(ui.max_rect().min, vec2(4000.0, 4000.0));
                let mut sizer = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(area)
                        .sizing_pass()
                        .invisible(),
                );
                let mut cfg = Config::default();
                header(
                    &mut sizer,
                    &mut cfg,
                    &mut true,
                    &Control::default(),
                    Local::now(),
                );
                width = sizer.min_rect().width();
            });
            out.textures_delta.clear();
        }
        assert!(
            width > 200.0 && width < GRAPH_MIN_WIDTH,
            "header measured {width} wide"
        );
    }

    #[test]
    fn previewing_does_not_change_header_height() {
        let normal = header_height(&Control::default());
        let previewing = header_height(&Control {
            preview: Some(Preview {
                temp: 2000,
                expires: f64::MAX,
            }),
            ..Control::default()
        });
        let paused = header_height(&Control {
            paused_until: Some(i64::MAX),
            ..Control::default()
        });
        assert_eq!(normal, previewing);
        assert_eq!(normal, paused);
    }

    #[test]
    fn temp_frac_round_trips() {
        for k in [1000, 1900, 3400, 5000, 6500] {
            assert_eq!(frac_temp(temp_frac(k)), k);
        }
    }

    #[test]
    fn twelve_and_24_hour_formats() {
        USE_12H.store(true, Ordering::Relaxed);
        assert_eq!(fmt_minutes(0.0), "12:00 AM");
        assert_eq!(fmt_minutes(19.0 * 60.0 + 5.0), "7:05 PM");
        assert_eq!(fmt_hour(12), "12p");
        USE_12H.store(false, Ordering::Relaxed);
        assert_eq!(fmt_minutes(19.0 * 60.0 + 5.0), "19:05");
        assert_eq!(fmt_hour(6), "06");
    }

    #[test]
    fn points_stay_between_their_neighbours() {
        // Graph starts at 06:00; points: wake 07:00, day 07:30, sunset 19:00,
        // evening 19:50, wind-down 21:30, bedtime 23:00
        let origin = 6.0 * 60.0;
        let pts: Vec<(f64, u32)> = [7.0, 7.5, 19.0, 19.0 + 50.0 / 60.0, 21.5, 23.0]
            .iter()
            .map(|h| (h * 60.0, 3000))
            .collect();
        let h = |x: f64| x * 60.0;
        // Sunset dragged past evening stops at evening; before day stops at day
        assert_eq!(clamp_between_neighbours(2, h(22.0), &pts, origin), pts[3].0);
        assert_eq!(clamp_between_neighbours(2, h(6.5), &pts, origin), pts[1].0);
        // Within range is untouched
        assert_eq!(clamp_between_neighbours(2, h(18.0), &pts, origin), h(18.0));
        // Bedtime can't go left of wind-down, but can go past midnight up to
        // the right edge (05:55, just before the graph wraps)
        assert_eq!(clamp_between_neighbours(5, h(8.0), &pts, origin), pts[4].0);
        assert_eq!(clamp_between_neighbours(5, h(2.0), &pts, origin), h(2.0));
        // Wake can't go right of day
        assert_eq!(clamp_between_neighbours(0, h(12.0), &pts, origin), pts[1].0);
    }

    #[test]
    fn unset_coordinates_show_nothing() {
        assert_eq!(fmt_coordinate(0.0), "");
        assert_eq!(fmt_coordinate(33.97), "33.97");
        assert_eq!(fmt_coordinate(-84.15), "-84.15");
        assert_eq!(fmt_coordinate(12.0), "12");
        assert_eq!(fmt_coordinate(0.05), "0.05");
    }

    #[test]
    fn minutes_between_wraps() {
        assert_eq!(minutes_between(23.0 * 60.0, 30.0), 90.0);
        assert_eq!(minutes_between(30.0, 23.0 * 60.0), -90.0);
    }

    #[test]
    fn dragging_points_moves_times_and_colours() {
        let mut cfg = Config::default();
        let t = times(&cfg);
        apply_drag(&mut cfg, &t, Grab::Point(2), 20.0 * 60.0, 6000);
        assert_eq!(
            (cfg.sunset_time, cfg.day_temp),
            (ClockTime::hm(20, 0), 6000)
        );
        // The three evening points move independently of each other
        apply_drag(&mut cfg, &t, Grab::Point(3), 19.0 * 60.0 + 40.0, 3500);
        apply_drag(&mut cfg, &t, Grab::Point(4), 21.0 * 60.0, 3000);
        apply_drag(&mut cfg, &t, Grab::Point(5), 60.0, 1500);
        assert_eq!((cfg.sunset_fade_min, cfg.sunset_temp), (40, 3500));
        assert_eq!(
            (cfg.wind_down_time, cfg.wind_down_temp),
            (ClockTime::hm(21, 0), 3000)
        );
        assert_eq!((cfg.bedtime, cfg.bedtime_temp), (ClockTime::hm(1, 0), 1500));
        // Dragging a fade end before its start clamps to zero, not 360
        apply_drag(&mut cfg, &t, Grab::Point(1), 6.0 * 60.0, 6500);
        assert_eq!(cfg.wake_fade_min, 0);
    }

    #[test]
    fn plateaus_only_change_height() {
        let mut cfg = Config::default();
        let before = cfg.clone();
        let t = times(&cfg);
        apply_drag(&mut cfg, &t, Grab::Plateau(1), 3.0, 1800);
        assert_eq!(cfg.bedtime_temp, 1800);
        assert_eq!(
            Config {
                bedtime_temp: before.bedtime_temp,
                ..cfg
            },
            before
        );
    }
}
