//! Windows support: helpers shared by the Windows parts of LibreFlux

pub mod desktop;
pub mod screen;

use std::io;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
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
    let (key, name, data) = (wide(key), wide(name), wide(value));
    // SAFETY: the data length is given in bytes, including the nul
    let status = unsafe {
        RegSetKeyValueW(
            root,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    };
    win_result(status)
}

pub fn reg_delete(root: HKEY, key: &str, name: &str) -> io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    // SAFETY: plain strings in
    let status = unsafe { RegDeleteKeyValueW(root, key.as_ptr(), name.as_ptr()) };
    if status == windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND {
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
