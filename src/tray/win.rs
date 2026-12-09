//! The tray icon on Windows (the notification area): click to open the
//! window, right-click for the menu

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON, HMENU,
    ICONINFO, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_ENDSESSION, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
};

use super::{Act, Actions, Item, SIGNALLED, Shown, logo_argb, menu, status_line};
use crate::win::{fill_wide, wide};

/// Clicks on the icon arrive as this message
const WM_TRAY: u32 = WM_APP + 1;
/// The tooltip needs updating
const WM_REFRESH: u32 = WM_APP + 2;
const ICON_ID: u32 = 1;

struct State {
    shown: Shown,
    actions: Actions,
    icon: HICON,
}

// SAFETY: the icon handle is only used from the tray thread
unsafe impl Send for State {}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Sent to every window when Explorer (and so the taskbar) restarts
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub struct TrayHandle {
    hwnd: usize,
    thread: JoinHandle<()>,
}

pub fn spawn(shown: Shown, actions: Actions) -> Option<TrayHandle> {
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        // SAFETY: plain Win32 calls on this thread's own window
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            *STATE.lock().unwrap() = Some(State {
                shown,
                actions,
                icon: make_icon(GetSystemMetrics(SM_CXSMICON).max(16)),
            });
            let hwnd = create_window();
            let _ = tx.send(hwnd as usize);
            if hwnd.is_null() {
                return;
            }
            TASKBAR_CREATED.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                Ordering::SeqCst,
            );
            notify(hwnd, NIM_ADD);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    match rx.recv() {
        Ok(hwnd) if hwnd != 0 => Some(TrayHandle { hwnd, thread }),
        _ => {
            eprintln!("libreflux: couldn't create the tray icon; running without one");
            None
        }
    }
}

impl TrayHandle {
    pub fn update(&self, shown: Shown) {
        if let Some(s) = STATE.lock().unwrap().as_mut() {
            s.shown = shown;
        }
        // SAFETY: posting to our own window
        unsafe { PostMessageW(self.hwnd as HWND, WM_REFRESH, 0, 0) };
    }

    pub fn shutdown(self) {
        // SAFETY: posting to our own window
        unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
        let _ = self.thread.join();
    }
}

unsafe fn create_window() -> HWND {
    let class = wide("LibreFluxTray");
    // SAFETY: zeroed is a valid WNDCLASSW; the fields that matter are set
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        // A hidden top-level window (not message-only, so it hears about
        // the taskbar restarting)
        CreateWindowExW(
            0,
            class.as_ptr(),
            wide("LibreFlux").as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    }
}

/// Add, update or remove the notification-area icon
unsafe fn notify(hwnd: HWND, message: u32) {
    let state = STATE.lock().unwrap();
    let Some(s) = state.as_ref() else { return };
    // SAFETY: zeroed is a valid NOTIFYICONDATAW once `cbSize` is set
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = ICON_ID;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = s.icon;
    fill_wide(
        &mut data.szTip,
        &format!("LibreFlux - {}", status_line(&s.shown.target)),
    );
    drop(state);
    // SAFETY: `data` is fully set up
    unsafe { Shell_NotifyIconW(message, &data) };
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: all calls are on this thread's own window and menu
    unsafe {
        match msg {
            WM_TRAY => match lparam as u32 {
                WM_LBUTTONUP => perform(Act::Open),
                WM_RBUTTONUP => show_menu(hwnd),
                _ => {}
            },
            WM_REFRESH => notify(hwnd, NIM_MODIFY),
            WM_ENDSESSION if wparam != 0 => {
                // Signing out: let the main loop put the colour back first
                SIGNALLED.store(true, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            WM_CLOSE => {
                notify(hwnd, NIM_DELETE);
                DestroyWindow(hwnd);
            }
            WM_DESTROY => PostQuitMessage(0),
            m if m != 0 && m == TASKBAR_CREATED.load(Ordering::SeqCst) => notify(hwnd, NIM_ADD),
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
    0
}

fn perform(act: Act) {
    let actions = STATE.lock().unwrap().as_ref().map(|s| s.actions.clone());
    if let Some(a) = actions {
        a.perform(act);
    }
}

/// Build a popup menu, recording each item's action at index `id - 1`
unsafe fn build_menu(items: Vec<Item>, acts: &mut Vec<Act>) -> HMENU {
    // SAFETY: appending to a menu we just created
    unsafe {
        let menu = CreatePopupMenu();
        for item in items {
            match item {
                Item::Label(text) => {
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&text).as_ptr());
                }
                Item::Action(text, act) | Item::Check(text, false, act) => {
                    acts.push(act);
                    AppendMenuW(menu, MF_STRING, acts.len(), wide(text).as_ptr());
                }
                Item::Check(text, true, act) => {
                    acts.push(act);
                    AppendMenuW(
                        menu,
                        MF_STRING | MF_CHECKED,
                        acts.len(),
                        wide(text).as_ptr(),
                    );
                }
                Item::Sub(text, items) => {
                    let sub = build_menu(items, acts);
                    AppendMenuW(menu, MF_POPUP, sub as usize, wide(text).as_ptr());
                }
                Item::Separator => {
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                }
            }
        }
        menu
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let Some(shown) = STATE.lock().unwrap().as_ref().map(|s| s.shown) else {
        return;
    };
    let mut acts = Vec::new();
    // SAFETY: our own window and menu; the menu is destroyed afterwards
    unsafe {
        let menu = build_menu(menu(&shown), &mut acts);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        // Without this the menu doesn't close when clicking elsewhere
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        if id > 0
            && let Some(&act) = acts.get(id as usize - 1)
        {
            perform(act);
        }
    }
}

/// The logo as a Windows icon
unsafe fn make_icon(size: i32) -> HICON {
    // SAFETY: the bitmaps are created, filled and freed here
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            // Negative: rows run top to bottom
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits = std::ptr::null_mut();
        let colour = CreateDIBSection(
            std::ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if colour.is_null() || bits.is_null() {
            return std::ptr::null_mut();
        }
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (size * size * 4) as usize);
        // ARGB in, BGRA out
        let argb = logo_argb(size);
        for (dst, src) in pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(argb.as_chunks::<4>().0)
        {
            dst.copy_from_slice(&[src[3], src[2], src[1], src[0]]);
        }
        // All zero: the colour bitmap's alpha does the masking
        let mask_bits = vec![0u8; (size as usize).div_ceil(16) * 2 * size as usize];
        let mask = CreateBitmap(size, size, 1, 1, mask_bits.as_ptr().cast());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: colour,
        };
        let icon = CreateIconIndirect(&info);
        DeleteObject(colour);
        DeleteObject(mask);
        icon
    }
}
