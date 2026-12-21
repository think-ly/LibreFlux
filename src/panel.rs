//! Works out which screen corner the tray icon is most likely in, from the
//! desktop's own settings, so the window can open next to it
//!
//! - GNOME: the top bar, on the side the AppIndicator extension puts tray
//!   icons (`tray-pos`); or wherever Dash to Panel has moved the panel
//! - KDE Plasma: the edge of the panel that holds the system tray, read from
//!   `plasma-org.kde.plasma.desktop-appletsrc`
//! - Other X11 desktops (Xfce, MATE, Cinnamon...): the edge a panel takes
//!   space from, from the usable area the window manager publishes
//! - Windows: the taskbar's edge
//! - macOS: the menu bar, top right

#[cfg(freedesktop)]
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// macOS only ever uses the top right
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub enum Corner {
    // Windows never puts the tray top-left
    #[cfg_attr(windows, allow(dead_code))]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub fn is_top(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::TopRight)
    }
    pub fn is_left(self) -> bool {
        matches!(self, Corner::TopLeft | Corner::BottomLeft)
    }
}

/// A rectangle in pixels (a monitor, or the usable part of one)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Where a window of `w`×`h` pixels (frame included) goes in `corner` of
/// `area`, `gap` pixels in from its edges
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

#[cfg(target_os = "macos")]
pub fn tray_corner() -> Corner {
    Corner::TopRight
}

#[cfg(windows)]
pub fn tray_corner() -> Corner {
    use windows_sys::Win32::UI::Shell::{
        ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETTASKBARPOS, APPBARDATA, SHAppBarMessage,
    };
    // SAFETY: zeroed is a valid APPBARDATA once `cbSize` is set
    let mut data: APPBARDATA = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
    // SAFETY: `data` is a properly sized, writable struct
    if unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut data) } == 0 {
        return Corner::BottomRight;
    }
    edge_corner(match data.uEdge {
        ABE_TOP => Edge::Top,
        ABE_LEFT => Edge::Left,
        ABE_RIGHT => Edge::Right,
        _ => Edge::Bottom,
    })
}

#[cfg(freedesktop)]
pub fn tray_corner() -> Corner {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if desktop.contains("kde") {
        kde().unwrap_or(Corner::BottomRight)
    } else if desktop.contains("gnome") {
        gnome().unwrap_or(Corner::TopRight)
    } else if desktop.contains("hyprland") || desktop.contains("cosmic") {
        // Waybar and the COSMIC panel sit at the top by default, tray on the right
        Corner::TopRight
    } else {
        // Otherwise most desktops keep a bottom panel with the tray at its end
        panel_edge().map_or(Corner::BottomRight, edge_corner)
    }
}

#[cfg(freedesktop)]
fn panel_edge() -> Option<Edge> {
    let display = crate::screen::Display::connect()?;
    let mon = display.primary_monitor()?;
    reserved_edge(mon, display.work_area(mon))
}

#[cfg(freedesktop)]
/// The edge of `mon` that panels keep out of `area`; top first, as desktops
/// with two panels (MATE) put the tray on the top one
fn reserved_edge(mon: Monitor, area: Monitor) -> Option<Edge> {
    let right = |m: Monitor| m.x + m.width as i32;
    let bottom = |m: Monitor| m.y + m.height as i32;
    if area.y > mon.y {
        Some(Edge::Top)
    } else if bottom(area) < bottom(mon) {
        Some(Edge::Bottom)
    } else if area.x > mon.x {
        Some(Edge::Left)
    } else if right(area) < right(mon) {
        Some(Edge::Right)
    } else {
        None
    }
}

#[cfg(freedesktop)]
fn gsettings(args: &[&str]) -> Option<String> {
    let out = Command::new("gsettings").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(freedesktop)]
fn gnome() -> Option<Corner> {
    let enabled = gsettings(&["get", "org.gnome.shell", "enabled-extensions"]).unwrap_or_default();
    if enabled.contains("dash-to-panel@jderose9.github.com") {
        // Dash to Panel replaces the top bar; its schema may live inside the
        // extension's folder
        let schema = "org.gnome.shell.extensions.dash-to-panel";
        let dir = dirs::data_dir()
            .map(|d| d.join("gnome-shell/extensions/dash-to-panel@jderose9.github.com/schemas"))
            .unwrap_or_default();
        let dir = dir.to_string_lossy();
        let read = |key: &str| {
            gsettings(&["get", schema, key])
                .or_else(|| gsettings(&["--schemadir", &dir, "get", schema, key]))
        };
        let pos = read("panel-positions").or_else(|| read("panel-position"));
        if let Some(edge) = pos.as_deref().and_then(first_edge) {
            return Some(edge_corner(edge));
        }
    }
    // The standard top bar: tray icons on the side the AppIndicator
    // extension is set to (right unless changed)
    let side = gsettings(&["get", "org.gnome.shell.extensions.appindicator", "tray-pos"])
        .unwrap_or_default();
    Some(if side.contains("left") {
        Corner::TopLeft
    } else {
        Corner::TopRight
    })
}

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

#[cfg(freedesktop)]
/// The first TOP/BOTTOM/LEFT/RIGHT in a Dash to Panel setting value
fn first_edge(value: &str) -> Option<Edge> {
    let v = value.to_ascii_uppercase();
    [
        ("TOP", Edge::Top),
        ("BOTTOM", Edge::Bottom),
        ("LEFT", Edge::Left),
        ("RIGHT", Edge::Right),
    ]
    .into_iter()
    .filter_map(|(name, edge)| v.find(name).map(|i| (i, edge)))
    .min_by_key(|(i, _)| *i)
    .map(|(_, edge)| edge)
}

/// Where the tray sits on a panel along `edge`: at the right end of a
/// horizontal panel, at the bottom of a vertical one
#[cfg(not(target_os = "macos"))]
fn edge_corner(edge: Edge) -> Corner {
    match edge {
        Edge::Top => Corner::TopRight,
        Edge::Bottom => Corner::BottomRight,
        Edge::Left => Corner::BottomLeft,
        Edge::Right => Corner::BottomRight,
    }
}

#[cfg(freedesktop)]
fn kde() -> Option<Corner> {
    let path = dirs::config_dir()?.join("plasma-org.kde.plasma.desktop-appletsrc");
    kde_corner(&std::fs::read_to_string(path).ok()?)
}

#[cfg(freedesktop)]
/// Find the panel containing the system tray in a Plasma applets config,
/// and map its edge (`location`: 3 top, 4 bottom, 5 left, 6 right)
fn kde_corner(config: &str) -> Option<Corner> {
    // Collect each [Containments][N] group's keys, and which containments
    // hold a system tray applet ([Containments][N][Applets][M])
    let mut panels: Vec<(String, Option<u32>)> = Vec::new(); // (id, location)
    let mut tray_in: Option<String> = None;
    let mut group: Vec<String> = Vec::new();
    let mut plugin_of_group: Option<String> = None;
    let mut location_of_group: Option<u32> = None;

    let mut finish = |group: &[String], plugin: Option<String>, location: Option<u32>| match (
        group,
        plugin.as_deref(),
    ) {
        ([c, id], Some("org.kde.panel")) if c == "Containments" => {
            panels.push((id.clone(), location));
        }
        ([c, id, a, _], Some("org.kde.plasma.systemtray"))
            if c == "Containments" && a == "Applets" =>
        {
            tray_in.get_or_insert(id.clone());
        }
        _ => {}
    };
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            finish(&group, plugin_of_group.take(), location_of_group.take());
            group = line
                .split(']')
                .filter_map(|p| p.strip_prefix('['))
                .map(String::from)
                .collect();
        } else if let Some(v) = line.strip_prefix("plugin=") {
            plugin_of_group = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("location=") {
            location_of_group = v.parse().ok();
        }
    }
    finish(&group, plugin_of_group, location_of_group);

    let panel = tray_in
        .and_then(|id| panels.iter().find(|(p, _)| *p == id))
        .or(panels.first())?;
    let edge = match panel.1? {
        3 => Edge::Top,
        5 => Edge::Left,
        6 => Edge::Right,
        _ => Edge::Bottom,
    };
    Some(edge_corner(edge))
}

#[cfg(all(test, freedesktop))]
mod tests {
    use super::*;

    #[test]
    fn dash_to_panel_values() {
        assert_eq!(
            first_edge("'{\"0\":\"BOTTOM\",\"1\":\"TOP\"}'"),
            Some(Edge::Bottom)
        );
        assert_eq!(first_edge("'LEFT'"), Some(Edge::Left));
        assert_eq!(first_edge("''"), None);
    }

    const PLASMA: &str = "\
[Containments][1]
plugin=org.kde.plasma.folder

[Containments][2]
location=3
plugin=org.kde.panel

[Containments][2][Applets][5]
plugin=org.kde.plasma.kickoff

[Containments][7]
location=5
plugin=org.kde.panel

[Containments][7][Applets][9]
plugin=org.kde.plasma.systemtray
";

    #[test]
    fn kde_uses_the_panel_with_the_tray() {
        // Panel 2 is at the top, but the tray is on panel 7 (left edge)
        assert_eq!(kde_corner(PLASMA), Some(Corner::BottomLeft));
    }

    #[test]
    fn kde_default_bottom_panel() {
        let cfg = "[Containments][2]\nlocation=4\nplugin=org.kde.panel\n\n\
                   [Containments][2][Applets][8]\nplugin=org.kde.plasma.systemtray\n";
        assert_eq!(kde_corner(cfg), Some(Corner::BottomRight));
    }

    #[test]
    fn panel_edge_from_work_area() {
        let mon = Monitor {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let area = |x, y, width, height| Monitor {
            x,
            y,
            width,
            height,
        };
        // Xfce's top panel
        assert_eq!(reserved_edge(mon, area(0, 34, 2560, 1406)), Some(Edge::Top));
        assert_eq!(
            reserved_edge(mon, area(0, 0, 2560, 1400)),
            Some(Edge::Bottom)
        );
        assert_eq!(
            reserved_edge(mon, area(48, 0, 2512, 1440)),
            Some(Edge::Left)
        );
        assert_eq!(reserved_edge(mon, mon), None);
    }
}

#[cfg(test)]
mod corner_tests {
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
        // Bigger than the area: pinned to its top-left rather than off-screen
        assert_eq!(
            corner_position(area, 2000.0, 900.0, 10.0, Corner::BottomRight),
            (100.0, 50.0)
        );
    }
}
