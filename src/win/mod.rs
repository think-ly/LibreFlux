//! Windows support: helpers shared by the Windows parts of LibreFlux

pub mod desktop;
pub mod screen;

use std::io;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, REG_SZ, REG_VALUE_TYPE, RRF_NOEXPAND, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};

/// A nul-terminated UTF-16 copy of `s`, for Win32 calls
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Copy `s` into a fixed-size UTF-16 field, truncating and nul-terminating
pub fn fill_wide(field: &mut [u16], s: &str) {
    let n = field.len().saturating_sub(1);
    let mut len = 0;
    for (dst, src) in field.iter_mut().zip(s.encode_utf16().take(n)) {
        *dst = src;
        len += 1;
    }
    if let Some(end) = field.get_mut(len) {
        *end = 0;
    }
}

pub fn reg_dword(root: HKEY, key: &str, name: &str) -> Option<u32> {
    let (key, name) = (wide(key), wide(name));
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: the buffers outlive the call and `size` matches `value`
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

pub fn reg_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let mut buf = vec![0u16; 2048];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: `size` is the buffer's length in bytes
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

pub fn reg_set_string(root: HKEY, key: &str, name: &str, value: &str) -> io::Result<()> {
    reg_set(root, key, name, value, REG_SZ)
}

/// Store a string value of the given kind (`REG_SZ` or `REG_EXPAND_SZ`)
pub fn reg_set(
    root: HKEY,
    key: &str,
    name: &str,
    value: &str,
    kind: REG_VALUE_TYPE,
) -> io::Result<()> {
    let (key, name, data) = (wide(key), wide(name), wide(value));
    // SAFETY: the data length is given in bytes, including the nul
    let status = unsafe {
        RegSetKeyValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            kind,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    win_result(status)
}

/// A string value of any length as stored, with any %VARIABLES% left in,
/// and its kind; none if there's no such value
pub fn reg_raw_string(
    root: HKEY,
    key: &str,
    name: &str,
) -> io::Result<Option<(String, REG_VALUE_TYPE)>> {
    let (key, name) = (wide(key), wide(name));
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;
    let mut buf: Vec<u16> = Vec::new();
    loop {
        let mut kind: REG_VALUE_TYPE = 0;
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: `size` is the buffer's length in bytes (a null buffer of
        // size 0 asks for the length)
        let status = unsafe {
            RegGetValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                flags,
                &mut kind,
                if buf.is_empty() {
                    std::ptr::null_mut()
                } else {
                    buf.as_mut_ptr().cast()
                },
                &mut size,
            )
        };
        match status {
            ERROR_SUCCESS if !buf.is_empty() => {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                return Ok(Some((String::from_utf16_lossy(&buf[..len]), kind)));
            }
            // The length, or it grew in between
            ERROR_SUCCESS | ERROR_MORE_DATA => buf = vec![0; size as usize / 2 + 1],
            ERROR_FILE_NOT_FOUND => return Ok(None),
            e => return Err(io::Error::from_raw_os_error(e as i32)),
        }
    }
}

/// Tell running programs the user's environment variables changed, as
/// System Settings does (Explorer then starts new terminals with them)
pub fn announce_environment() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };
    let area = wide("Environment");
    // SAFETY: `area` outlives the call, which waits at most a second per
    // window
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            area.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            1000,
            std::ptr::null_mut(),
        );
    }
}

pub fn reg_delete(root: HKEY, key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    // SAFETY: plain strings in
    let status = unsafe { RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr()) };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    win_result(status)
}

fn win_result(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// Send `println!`/`eprintln!` output to the console LibreFlux was started
/// from, if any (it's built as a GUI program, so it has none of its own)
pub fn attach_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: no arguments to get wrong; fails harmlessly with no console
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Does the user's locale use a 12-hour clock?
pub fn locale_uses_12h() -> bool {
    use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_STIMEFORMAT};
    let mut buf = [0u16; 80];
    // SAFETY: a null name means the user's default locale
    let n = unsafe {
        GetLocaleInfoEx(
            std::ptr::null(),
            LOCALE_STIMEFORMAT,
            buf.as_mut_ptr(),
            buf.len() as i32,
        )
    };
    let format = String::from_utf16_lossy(&buf[..(n.max(1) - 1) as usize]);
    // "h" is the 12-hour hour, "H" the 24-hour one
    format.contains('h') || format.contains("tt")
}
