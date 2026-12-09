//! Screen geometry and window state for the settings window on Windows,
//! matching what the X11 module offers on Linux

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint,
};
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor,
    MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetClientRect, GetWindowLongPtrW, GetWindowRect, WS_EX_TOPMOST,
    WS_OVERLAPPEDWINDOW,
};

use crate::panel::Monitor;

pub struct Display {
    primary: HMONITOR,
}

fn to_monitor(r: RECT) -> Monitor {
    Monitor {
        x: r.left,
        y: r.top,
        width: (r.right - r.left).max(0) as u32,
        height: (r.bottom - r.top).max(0) as u32,
    }
}

impl Display {
    pub fn connect() -> Option<Self> {
        // SAFETY: plain calls; winit asks for the same DPI awareness later
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let primary = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            (!primary.is_null()).then_some(Self { primary })
        }
    }

    fn dpi(&self) -> u32 {
        let (mut x, mut y) = (96, 96);
        // SAFETY: valid monitor handle and out-pointers
        unsafe { GetDpiForMonitor(self.primary, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        x.max(1)
    }

    /// Pixels per point on the primary monitor
    pub fn scale(&self) -> f32 {
        self.dpi() as f32 / 96.0
    }

    fn info(&self) -> Option<MONITORINFO> {
        // SAFETY: zeroed is valid once `cbSize` is set
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        // SAFETY: valid monitor handle and a properly sized struct
        (unsafe { GetMonitorInfoW(self.primary, &mut info) } != 0).then_some(info)
    }

    pub fn primary_monitor(&self) -> Option<Monitor> {
        self.info().map(|i| to_monitor(i.rcMonitor))
    }

    /// The primary monitor's area outside the taskbar
    pub fn work_area(&self, mon: Monitor) -> Monitor {
        self.info().map(|i| to_monitor(i.rcWork)).unwrap_or(mon)
    }

    /// The frame (left, right, top, bottom, in pixels) around a normal
    /// window, including the invisible resize borders
    pub fn typical_frame_extents(&self) -> Option<(u32, u32, u32, u32)> {
        let mut r = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // SAFETY: `r` is a valid RECT
        let ok = unsafe { AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, 0, 0, self.dpi()) };
        (ok != 0).then_some((
            (-r.left) as u32,
            r.right as u32,
            (-r.top) as u32,
            r.bottom as u32,
        ))
    }
}

pub struct Native {
    display: Display,
    hwnd: HWND,
}

impl Native {
    pub fn for_frame(frame: &eframe::Frame) -> Option<Self> {
        let hwnd = match frame.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(h) => h.hwnd.get() as HWND,
            _ => return None,
        };
        Some(Self {
            display: Display::connect()?,
            hwnd,
        })
    }

    pub fn display(&self) -> &Display {
        &self.display
    }

    pub fn always_on_top(&self) -> Option<bool> {
        // SAFETY: our own window
        let style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) };
        Some(style as u32 & WS_EX_TOPMOST != 0)
    }

    /// The window's frame (left, right, top, bottom, in pixels)
    pub fn frame_extents(&self) -> Option<(u32, u32, u32, u32)> {
        let zero = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let (mut outer, mut client) = (zero, zero);
        let mut origin = POINT { x: 0, y: 0 };
        // SAFETY: our own window and valid out-pointers
        unsafe {
            if GetWindowRect(self.hwnd, &mut outer) == 0
                || GetClientRect(self.hwnd, &mut client) == 0
                || ClientToScreen(self.hwnd, &mut origin) == 0
            {
                return None;
            }
        }
        let d = |v: i32| v.max(0) as u32;
        Some((
            d(origin.x - outer.left),
            d(outer.right - (origin.x + client.right)),
            d(origin.y - outer.top),
            d(outer.bottom - (origin.y + client.bottom)),
        ))
    }
}
