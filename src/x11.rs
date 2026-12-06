//! A little X11 help for the settings window, which runs under X11
//! (XWayland on Wayland desktops) so that "keep on top" and placing the
//! window work the same on GNOME and KDE.
//!
//! The desktop's own "Always on Top" menu item and our checkbox both use the
//! standard `_NET_WM_STATE_ABOVE` window state, so reading it back keeps the
//! two in sync.

use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::panel::Corner;

/// A rectangle in X pixels (a monitor, or the usable part of one).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Where a window of `w`×`h` pixels (frame included) goes in `corner` of
/// `area`, `gap` pixels in from its edges.
pub fn corner_position(area: Monitor, w: f32, h: f32, gap: f32, corner: Corner) -> (f32, f32) {
    let x = if corner.is_left() {
        area.x as f32 + gap
    } else {
        area.x as f32 + area.width as f32 - w - gap
    };
    let y = if corner.is_top() {
        area.y as f32 + gap
    } else {
        area.y as f32 + area.height as f32 - h - gap
    };
    (x.max(area.x as f32), y.max(area.y as f32))
}

/// A connection to the X server, for questions about the screen.
pub struct Display {
    conn: RustConnection,
    root: Window,
}

impl Display {
    pub fn connect() -> Option<Self> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        Some(Self { conn, root })
    }

    fn atom(&self, name: &str) -> Option<Atom> {
        Some(
            self.conn
                .intern_atom(false, name.as_bytes())
                .ok()?
                .reply()
                .ok()?
                .atom,
        )
    }

    fn cardinals(&self, window: Window, name: &str) -> Option<Vec<u32>> {
        let atom = self.atom(name)?;
        let reply = self
            .conn
            .get_property(false, window, atom, AtomEnum::CARDINAL, 0, 1024)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.value32()?.collect())
    }

    /// The display scale apps get from X11 (`Xft.dpi` / 96), which is what
    /// the settings window's points are measured in.
    pub fn scale(&self) -> f32 {
        let resources = self
            .conn
            .get_property(
                false,
                self.root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                65536,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| String::from_utf8_lossy(&r.value).into_owned())
            .unwrap_or_default();
        resources
            .lines()
            .find_map(|l| l.strip_prefix("Xft.dpi:"))
            .and_then(|v| v.trim().parse::<f32>().ok())
            .map_or(1.0, |dpi| dpi / 96.0)
    }

    /// The primary monitor (where GNOME's top bar and usually the tray are).
    pub fn primary_monitor(&self) -> Option<Monitor> {
        let reply = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()?
            .reply()
            .ok()?;
        let all: Vec<(Monitor, bool)> = reply
            .monitors
            .iter()
            .map(|m| {
                let mon = Monitor {
                    x: m.x as i32,
                    y: m.y as i32,
                    width: m.width as u32,
                    height: m.height as u32,
                };
                (mon, m.primary)
            })
            .collect();
        all.iter()
            .find(|(_, primary)| *primary)
            .or(all.first())
            .map(|(m, _)| *m)
    }

    /// The part of `mon` not covered by panels or docks. Uses the
    /// per-monitor work areas Mutter publishes (`_GTK_WORKAREAS_D0`), then
    /// the desktop-wide `_NET_WORKAREA` (KWin, others), then the monitor.
    pub fn work_area(&self, mon: Monitor) -> Monitor {
        let to_rect = |c: &[u32]| Monitor {
            x: c[0] as i32,
            y: c[1] as i32,
            width: c[2],
            height: c[3],
        };
        let inside = |r: &Monitor| {
            let (cx, cy) = (r.x + r.width as i32 / 2, r.y + r.height as i32 / 2);
            cx >= mon.x
                && cy >= mon.y
                && cx < mon.x + mon.width as i32
                && cy < mon.y + mon.height as i32
        };
        if let Some(areas) = self.cardinals(self.root, "_GTK_WORKAREAS_D0")
            && let Some(r) = areas
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| to_rect(c))
                .find(inside)
        {
            return r;
        }
        if let Some(c) = self
            .cardinals(self.root, "_NET_WORKAREA")
            .filter(|c| c.len() >= 4)
        {
            return intersect(mon, to_rect(&c[..4]));
        }
        mon
    }

    /// Ask the window manager to publish the frame (title bar and borders)
    /// it would give `window` (`_NET_REQUEST_FRAME_EXTENTS`).
    fn request_frame_extents(&self, window: Window) {
        let Some(atom) = self.atom("_NET_REQUEST_FRAME_EXTENTS") else {
            return;
        };
        let event = ClientMessageEvent::new(32, window, atom, [0u32; 5]);
        let mask = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT;
        let _ = self.conn.send_event(false, self.root, mask, event);
        let _ = self.conn.flush();
    }

    fn frame_extents_of(&self, window: Window) -> Option<(u32, u32, u32, u32)> {
        let v = self.cardinals(window, "_NET_FRAME_EXTENTS")?;
        (v.len() == 4).then(|| (v[0], v[1], v[2], v[3]))
    }

    /// The frame (left, right, top, bottom, in pixels) the window manager
    /// gives normal windows, found by asking about a temporary window that's
    /// never shown.
    pub fn typical_frame_extents(&self) -> Option<(u32, u32, u32, u32)> {
        let window = self.conn.generate_id().ok()?;
        self.conn
            .create_window(
                0,
                window,
                self.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new(),
            )
            .ok()?;
        self.request_frame_extents(window);
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut extents = None;
        while Instant::now() < deadline {
            extents = self.frame_extents_of(window);
            if extents.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.conn.destroy_window(window);
        let _ = self.conn.flush();
        extents
    }
}

/// X11 access for the settings window itself.
pub struct X11 {
    display: Display,
    window: Window,
    net_wm_state: Atom,
    above: Atom,
}

impl X11 {
    /// Connect for the given eframe window, if it's an X11 window.
    pub fn for_frame(frame: &eframe::Frame) -> Option<Self> {
        let window = match frame.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok()?,
            RawWindowHandle::Xcb(h) => h.window.get(),
            _ => return None,
        };
        let display = Display::connect()?;
        // winit leaves the instance half of WM_CLASS empty, which can stop
        // the desktop matching the window to its launcher entry (and so
        // showing a generic icon for it). Set both halves.
        let class = format!("libreflux\0{}\0", crate::APP_ID);
        let _ = display.conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            class.as_bytes(),
        );
        let _ = display.conn.flush();
        let net_wm_state = display.atom("_NET_WM_STATE")?;
        let above = display.atom("_NET_WM_STATE_ABOVE")?;
        Some(Self {
            display,
            window,
            net_wm_state,
            above,
        })
    }

    pub fn display(&self) -> &Display {
        &self.display
    }

    /// Whether the window manager currently keeps the window above others.
    pub fn always_on_top(&self) -> Option<bool> {
        let reply = self
            .display
            .conn
            .get_property(false, self.window, self.net_wm_state, AtomEnum::ATOM, 0, 64)
            .ok()?
            .reply()
            .ok()?;
        Some(
            reply
                .value32()
                .is_some_and(|mut atoms| atoms.any(|a| a == self.above)),
        )
    }

    /// This window's frame (left, right, top, bottom) in pixels.
    pub fn frame_extents(&self) -> Option<(u32, u32, u32, u32)> {
        self.display.frame_extents_of(self.window)
    }
}

fn intersect(a: Monitor, b: Monitor) -> Monitor {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width as i32).min(b.x + b.width as i32);
    let bottom = (a.y + a.height as i32).min(b.y + b.height as i32);
    if right <= x || bottom <= y {
        return a;
    }
    Monitor {
        x,
        y,
        width: (right - x) as u32,
        height: (bottom - y) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners() {
        let area = Monitor {
            x: 100,
            y: 50,
            width: 1000,
            height: 800,
        };
        assert_eq!(
            corner_position(area, 300.0, 200.0, 10.0, Corner::TopRight),
            (790.0, 60.0)
        );
        assert_eq!(
            corner_position(area, 300.0, 200.0, 10.0, Corner::BottomLeft),
            (110.0, 640.0)
        );
        // Bigger than the area: pinned to its top-left rather than off-screen.
        assert_eq!(
            corner_position(area, 2000.0, 900.0, 10.0, Corner::BottomRight),
            (100.0, 50.0)
        );
    }
}
