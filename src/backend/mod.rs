//! Applies a colour temperature to the screen, either through the desktop's
//! own night light or by setting the display's gamma ramps directly:
//!
//! - [`gnome`]: GNOME Night Light, through its GSettings keys
//! - [`kde`]: KDE Plasma Night Light, through `kwinrc` and KWin's D-Bus API
//! - [`hyprland`]: Hyprland, through hyprsunset
//! - [`mutter_gamma`]: display gamma on GNOME, through Mutter's D-Bus API
//! - [`wayland_gamma`]: display gamma on wlroots-style Wayland compositors
//! - [`overlay`]: a warm overlay, for compositors with neither (COSMIC, or
//!   KDE Plasma on Wayland when gamma is forced)
//! - [`x11_gamma`]: display gamma on X11 sessions
//! - [`windows_gamma`]: display gamma on Windows, as f.lux does it
//! - [`mac_gamma`]: display gamma on macOS, as f.lux does it

#[cfg(freedesktop)]
pub mod gnome;
#[cfg(freedesktop)]
pub mod hyprland;
#[cfg(freedesktop)]
mod kconfig;
#[cfg(freedesktop)]
pub mod kde;
#[cfg(target_os = "macos")]
pub mod mac_gamma;
#[cfg(freedesktop)]
pub mod mutter_gamma;
#[cfg(freedesktop)]
pub mod overlay;
mod ramp;
#[cfg(freedesktop)]
pub mod wayland_gamma;
#[cfg(windows)]
pub mod windows_gamma;
#[cfg(freedesktop)]
pub mod x11_gamma;

use std::io;
#[cfg(freedesktop)]
use std::process::Command;

use crate::colour::{MIN_TEMP, NEUTRAL_TEMP};
use crate::config::Method;

pub trait Backend {
    fn name(&self) -> &'static str;

    /// Set the screen to `temp` kelvin (`NEUTRAL_TEMP` or above means no tint)
    fn apply(&mut self, temp: u32) -> io::Result<()>;

    /// Show `temp` temporarily (while a slider is dragged), or end the
    /// preview with `None`; after ending a preview the caller calls
    /// [`Backend::apply`] again
    fn preview(&mut self, temp: Option<u32>) -> io::Result<()> {
        match temp {
            Some(t) => self.apply(t),
            None => Ok(()),
        }
    }

    /// Whether this sets the same ramps the desktop's night light does, so
    /// it simply overrides it
    #[cfg(freedesktop)]
    fn replaces_night_light(&self) -> bool {
        false
    }

    /// The desktop's night light was just changed and may be fading for a
    /// few seconds, writing ramps as it goes
    #[cfg(freedesktop)]
    fn night_light_changed(&mut self) {}

    /// The warmest colour the system lets this reach, when that's short of
    /// what LibreFlux asks for
    fn limit(&self) -> Option<u32> {
        None
    }

    /// Called on every tick of the background loop, for backends that need
    /// to handle events (outputs appearing, compositor requests)
    fn tick(&mut self) {}

    /// Forget what was last set, so the next `apply` writes everything again
    /// (in case something else changed the settings meanwhile)
    fn invalidate(&mut self);

    /// Put the desktop's own night light settings back
    fn restore(&mut self) -> io::Result<()>;

    /// Stop, because the user picked another method; desktop night lights
    /// are left as they are, for the next method to take over smoothly
    fn hand_over(&mut self) -> io::Result<()> {
        self.restore()
    }
}

/// Gamma set directly, taking over from the desktop's night light; quitting
/// puts the night light's settings back
///
/// Gamma that replaces the night light's own ramps (GNOME) leaves the night
/// light on, frozen at the colour it had: turning it off would start a
/// seconds-long fade that fights the new ramps, and frozen it never writes
/// them again; an overlay, which would stack on top, turns it off instead
#[cfg(freedesktop)]
struct Exclusive {
    gamma: Box<dyn Backend>,
    native: Box<dyn Backend>,
    freeze: bool,
    frozen: bool,
}

#[cfg(freedesktop)]
impl Exclusive {
    fn new(mut gamma: Box<dyn Backend>, mut native: Box<dyn Backend>) -> Self {
        let freeze = gamma.replaces_night_light();
        if !freeze {
            if let Err(e) = native.apply(NEUTRAL_TEMP) {
                eprintln!("libreflux: couldn't turn off {}: {e}", native.name());
            }
            gamma.night_light_changed();
        }
        Self {
            gamma,
            native,
            freeze,
            frozen: false,
        }
    }
}

#[cfg(freedesktop)]
impl Backend for Exclusive {
    fn name(&self) -> &'static str {
        self.gamma.name()
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        if self.freeze && !self.frozen {
            // Usually already at this colour, so nothing visibly changes
            let _ = self.native.apply(temp);
            self.gamma.night_light_changed();
            self.frozen = true;
        }
        self.gamma.apply(temp)
    }

    fn preview(&mut self, temp: Option<u32>) -> io::Result<()> {
        self.gamma.preview(temp)
    }

    fn tick(&mut self) {
        self.gamma.tick();
    }

    fn invalidate(&mut self) {
        self.gamma.invalidate();
        if !self.freeze {
            // In case the night light was switched back on meanwhile
            self.native.invalidate();
            let _ = self.native.apply(NEUTRAL_TEMP);
        }
    }

    fn hand_over(&mut self) -> io::Result<()> {
        if self.freeze {
            // The night light is still on at about the same colour, ready
            // for the next method to drive it
            Ok(())
        } else {
            self.gamma.restore()
        }
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.freeze {
            // The night light fades from the frozen colour to the user's own
            // settings, writing over the gamma as it goes
            self.native.restore()
        } else {
            let gamma = self.gamma.restore();
            self.native.restore()?;
            gamma
        }
    }
}

#[cfg(freedesktop)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gnome,
    Kde,
    Hyprland,
    MutterGamma,
    WaylandGamma,
    Overlay,
    X11Gamma,
}

#[cfg(freedesktop)]
impl Kind {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "gnome" => Kind::Gnome,
            "kde" => Kind::Kde,
            "hyprland" => Kind::Hyprland,
            "gnome-gamma" => Kind::MutterGamma,
            "wayland-gamma" | "gamma" => Kind::WaylandGamma,
            "overlay" => Kind::Overlay,
            "x11-gamma" => Kind::X11Gamma,
            _ => return None,
        })
    }

    fn create(self) -> io::Result<Box<dyn Backend>> {
        fn boxed(b: impl Backend + 'static) -> Box<dyn Backend> {
            Box::new(b)
        }
        match self {
            Kind::Gnome => gnome::Gnome::new(System).map(boxed),
            Kind::Kde => kde::Kde::new(System).map(boxed),
            Kind::Hyprland => hyprland::Hyprland::new(System).map(boxed),
            Kind::MutterGamma => mutter_gamma::MutterGamma::new().map(boxed),
            Kind::WaylandGamma => wayland_gamma::WaylandGamma::new().map(boxed),
            Kind::Overlay => overlay::Overlay::new().map(boxed),
            Kind::X11Gamma => x11_gamma::X11Gamma::new().map(boxed),
        }
    }
}

/// What the session looks like, for choosing a backend
#[cfg(freedesktop)]
pub struct Session {
    pub desktop: String,
    pub hyprland: bool,
    pub wayland: bool,
    /// Whether a D-Bus name is owned (the night light services)
    pub has_service: Box<dyn Fn(&str) -> bool>,
}

#[cfg(freedesktop)]
impl Session {
    fn current() -> Self {
        let env = |k: &str| std::env::var_os(k).is_some();
        Session {
            desktop: std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .to_ascii_lowercase(),
            hyprland: env("HYPRLAND_INSTANCE_SIGNATURE"),
            wayland: env("WAYLAND_DISPLAY"),
            has_service: Box::new(|name| {
                System
                    .run(
                        "dbus-send",
                        &[
                            "--session",
                            "--print-reply",
                            "--dest=org.freedesktop.DBus",
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus.NameHasOwner",
                            &format!("string:{name}"),
                        ],
                    )
                    .is_ok_and(|out| out.contains("true"))
            }),
        }
    }

    fn is_kde(&self) -> bool {
        self.desktop.contains("kde")
    }

    fn is_gnome(&self) -> bool {
        self.desktop.contains("gnome")
    }

    fn is_hyprland(&self) -> bool {
        self.hyprland || self.desktop.contains("hyprland")
    }
}

/// Backends to try for `session`, best first; desktops with their own night
/// light use it; otherwise LibreFlux sets the display's gamma itself
#[cfg(freedesktop)]
pub fn candidates(session: &Session) -> Vec<Kind> {
    if session.is_kde() {
        vec![Kind::Kde]
    } else if session.is_gnome() {
        vec![Kind::Gnome]
    } else if session.is_hyprland() {
        vec![Kind::Hyprland, Kind::WaylandGamma]
    } else if session.desktop.contains("cosmic") {
        vec![Kind::WaylandGamma, Kind::Overlay]
    } else {
        let mut list = night_lights(session);
        list.extend(gamma_candidates(session));
        list
    }
}

/// The night light services running in a desktop LibreFlux doesn't know
#[cfg(freedesktop)]
fn night_lights(session: &Session) -> Vec<Kind> {
    let mut list = Vec::new();
    if (session.has_service)("org.gnome.SettingsDaemon.Color") {
        list.push(Kind::Gnome);
    }
    if (session.has_service)("org.kde.KWin") {
        list.push(Kind::Kde);
    }
    list
}

/// Ways to set the display's gamma (or the nearest thing) in `session`,
/// best first, for when gamma is forced
#[cfg(freedesktop)]
pub fn gamma_candidates(session: &Session) -> Vec<Kind> {
    let mut list = Vec::new();
    if session.is_gnome() || (session.has_service)("org.gnome.Mutter.DisplayConfig") {
        list.push(Kind::MutterGamma);
    }
    if session.wayland {
        // KWin offers no gamma control to apps, only the overlay
        if !session.is_kde() {
            list.push(Kind::WaylandGamma);
        }
        list.push(Kind::Overlay);
    } else {
        list.push(Kind::X11Gamma);
    }
    list
}

/// Whether this desktop has a night light of its own, so that the choice of
/// method matters
#[cfg(freedesktop)]
pub fn has_night_light() -> bool {
    candidates(&Session::current())
        .first()
        .is_some_and(|k| matches!(k, Kind::Gnome | Kind::Kde | Kind::Hyprland))
}

/// Neither Windows nor macOS lets apps drive its night light
#[cfg(not(freedesktop))]
pub fn has_night_light() -> bool {
    false
}

/// The desktop night light to switch off while gamma is forced
#[cfg(freedesktop)]
fn native_night_light(session: &Session) -> Option<Kind> {
    if session.is_kde() {
        Some(Kind::Kde)
    } else if session.is_gnome() {
        Some(Kind::Gnome)
    } else {
        night_lights(session).first().copied()
    }
}

/// Pick the backend for this session and `method`; `LIBREFLUX_BACKEND`
/// forces one (gnome, kde, hyprland, gnome-gamma, wayland-gamma, overlay,
/// x11-gamma); if gamma can't be set here, the night light is used instead
#[cfg(freedesktop)]
pub fn detect(method: Method) -> io::Result<Box<dyn Backend>> {
    let forced = std::env::var("LIBREFLUX_BACKEND")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !forced.is_empty() {
        let kind = Kind::from_name(&forced)
            .ok_or_else(|| io::Error::other(format!("unknown LIBREFLUX_BACKEND {forced:?}")))?;
        return kind
            .create()
            .map_err(|e| io::Error::other(format!("{kind:?}: {e}")));
    }
    let session = Session::current();
    let mut errors = Vec::new();
    if method == Method::Gamma {
        for kind in gamma_candidates(&session) {
            match kind.create() {
                Ok(gamma) => {
                    return Ok(match native_night_light(&session).map(Kind::create) {
                        Some(Ok(native)) => Box::new(Exclusive::new(gamma, native)),
                        _ => gamma,
                    });
                }
                Err(e) => errors.push(format!("{kind:?}: {e}")),
            }
        }
        eprintln!(
            "libreflux: can't set gamma here ({}); using the night light",
            errors.join("; ")
        );
    }
    for kind in candidates(&session) {
        match kind.create() {
            Ok(b) => return Ok(b),
            Err(e) => errors.push(format!("{kind:?}: {e}")),
        }
    }
    Err(io::Error::other(format!(
        "no way to change the screen colour here ({})",
        errors.join("; ")
    )))
}

/// Windows has no night light API for apps, so it's always gamma
#[cfg(windows)]
pub fn detect(_method: Method) -> io::Result<Box<dyn Backend>> {
    windows_gamma::WindowsGamma::new().map(|b| Box::new(b) as Box<dyn Backend>)
}

/// macOS has no public Night Shift API, so it's always gamma
#[cfg(target_os = "macos")]
pub fn detect(_method: Method) -> io::Result<Box<dyn Backend>> {
    mac_gamma::MacGamma::new().map(|b| Box::new(b) as Box<dyn Backend>)
}

/// Clamp to what night lights accept and round to 10 K: finer steps aren't
/// visible and just cause churn
pub fn round_temp(temp: u32) -> u32 {
    (temp.clamp(MIN_TEMP, NEUTRAL_TEMP) + 5) / 10 * 10
}

/// Runs external commands; real backends use [`System`]; tests record calls
#[cfg(freedesktop)]
pub trait Run {
    /// Run a program, returning trimmed stdout, or an error with stderr
    fn run(&mut self, prog: &str, args: &[&str]) -> io::Result<String>;
}

#[cfg(freedesktop)]
pub struct System;

#[cfg(freedesktop)]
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

#[cfg(all(test, freedesktop))]
mod tests {
    use super::*;

    fn session(desktop: &str, wayland: bool, services: &'static [&'static str]) -> Session {
        Session {
            desktop: desktop.to_ascii_lowercase(),
            hyprland: false,
            wayland,
            has_service: Box::new(move |n| services.contains(&n)),
        }
    }

    #[test]
    fn known_desktops() {
        assert_eq!(
            candidates(&session("ubuntu:GNOME", true, &[])),
            [Kind::Gnome]
        );
        assert_eq!(candidates(&session("KDE", true, &[])), [Kind::Kde]);
        assert_eq!(
            candidates(&session("Hyprland", true, &[])),
            [Kind::Hyprland, Kind::WaylandGamma]
        );
        assert_eq!(
            candidates(&session("COSMIC", true, &[])),
            [Kind::WaylandGamma, Kind::Overlay]
        );
    }

    #[test]
    fn hyprland_found_by_its_environment() {
        let mut s = session("", true, &[]);
        s.hyprland = true;
        assert_eq!(candidates(&s)[0], Kind::Hyprland);
    }

    #[test]
    fn unknown_desktops_use_running_services_then_gamma() {
        assert_eq!(
            candidates(&session("sway", true, &[])),
            [Kind::WaylandGamma, Kind::Overlay]
        );
        assert_eq!(candidates(&session("i3", false, &[])), [Kind::X11Gamma]);
        assert_eq!(
            candidates(&session(
                "Pantheon",
                true,
                &["org.gnome.SettingsDaemon.Color"]
            )),
            [Kind::Gnome, Kind::WaylandGamma, Kind::Overlay]
        );
    }

    #[test]
    fn forced_gamma() {
        assert_eq!(
            gamma_candidates(&session("ubuntu:GNOME", true, &[])),
            [Kind::MutterGamma, Kind::WaylandGamma, Kind::Overlay]
        );
        assert_eq!(
            gamma_candidates(&session("KDE", true, &[])),
            [Kind::Overlay]
        );
        assert_eq!(
            gamma_candidates(&session("KDE", false, &[])),
            [Kind::X11Gamma]
        );
        assert_eq!(
            native_night_light(&session("ubuntu:GNOME", true, &[])),
            Some(Kind::Gnome)
        );
        assert_eq!(native_night_light(&session("sway", true, &[])), None);
    }
}

#[cfg(all(test, freedesktop))]
pub mod testing {
    use super::*;

    /// Records every command; answers from a list of (prefix, reply) rules
    /// A reply of `None` makes that command fail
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
