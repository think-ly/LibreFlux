//! Screen geometry for the settings window on macOS, matching what the X11
//! module offers on Linux; in pixels, with the origin at the top left of the
//! screen with the menu bar (as winit has it, unlike AppKit)

use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::panel::Monitor;

pub struct Display {
    scale: f32,
    monitor: Monitor,
    work_area: Monitor,
    title_bar: u32,
}

impl Display {
    /// Only on the main thread, where AppKit can be asked
    pub fn connect() -> Option<Self> {
        let mtm = MainThreadMarker::new()?;
        // The first screen is the one with the menu bar
        let screen = NSScreen::screens(mtm).firstObject()?;
        let scale = screen.backingScaleFactor();
        let frame = screen.frame();
        // AppKit counts up from the bottom of that screen
        let to_pixels = |r: NSRect| Monitor {
            x: (r.origin.x * scale).round() as i32,
            y: ((frame.size.height - r.origin.y - r.size.height) * scale).round() as i32,
            width: (r.size.width * scale).round() as u32,
            height: (r.size.height * scale).round() as u32,
        };
        let content = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 400.0));
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let outer = NSWindow::frameRectForContentRect_styleMask(content, style, mtm);
        Some(Self {
            scale: scale as f32,
            monitor: to_pixels(frame),
            // Without the menu bar and the Dock
            work_area: to_pixels(screen.visibleFrame()),
            title_bar: ((outer.size.height - content.size.height) * scale).round() as u32,
        })
    }

    /// Pixels per point
    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn primary_monitor(&self) -> Option<Monitor> {
        Some(self.monitor)
    }

    pub fn work_area(&self, _mon: Monitor) -> Monitor {
        self.work_area
    }

    /// The frame (left, right, top, bottom, in pixels) around a normal
    /// window: just the title bar
    pub fn typical_frame_extents(&self) -> Option<(u32, u32, u32, u32)> {
        Some((0, 0, self.title_bar, 0))
    }
}

pub struct Native {
    display: Display,
}

impl Native {
    pub fn for_frame(_frame: &eframe::Frame) -> Option<Self> {
        Some(Self {
            display: Display::connect()?,
        })
    }

    pub fn display(&self) -> &Display {
        &self.display
    }

    /// macOS has no "Always on Top" of its own to follow
    pub fn always_on_top(&self) -> Option<bool> {
        None
    }

    pub fn frame_extents(&self) -> Option<(u32, u32, u32, u32)> {
        self.display.typical_frame_extents()
    }
}
