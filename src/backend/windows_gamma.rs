//! Display gamma on Windows through GDI's `SetDeviceGammaRamp`, the way f.lux
//! does it, on every display attached to the desktop
//!
//! Windows refuses ramps far from neutral unless the `GdiIcmGammaRange`
//! registry value allows the full range (`LibreFlux.exe unlock`); until then
//! LibreFlux uses the warmest colour Windows accepts

use std::io;
use std::time::{Duration, Instant};

use windows_sys::Win32::Graphics::Gdi::{
    CreateDCW, DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICEW, DeleteDC, EnumDisplayDevicesW,
    HDC,
};
use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows_sys::Win32::UI::ColorSystem::{GetDeviceGammaRamp, SetDeviceGammaRamp};

use super::{Backend, ramp, round_temp};
use crate::colour::{MIN_TEMP, NEUTRAL_TEMP};
use crate::win::{reg_dword, wide};

/// Set the ramps again this often: Windows resets them after display
/// changes, UAC prompts and some full-screen games
const REFRESH: Duration = Duration::from_secs(5);

const ICM_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ICM";
const FULL_RANGE: u32 = 256;

type Ramp = [u16; 3 * 256];

struct Display {
    /// Device name (eg `\\.\DISPLAY1`), nul-terminated
    name: Vec<u16>,
    original: Option<Box<Ramp>>,
}

pub struct WindowsGamma {
    displays: Vec<Display>,
    applied: Option<u32>,
    last_set: Instant,
    /// The warmest colour Windows has accepted, when it limits the range
    warmest: u32,
    /// Try past `warmest` once more, in case the refusal was a passing one
    retry: bool,
}

fn attached_displays() -> Vec<Vec<u16>> {
    let mut names = Vec::new();
    for i in 0.. {
        // SAFETY: zeroed is a valid DISPLAY_DEVICEW; `cb` is set as required
        let mut dd: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
        // SAFETY: `dd` is a properly sized, writable struct
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), i, &mut dd, 0) } == 0 {
            break;
        }
        if dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0 {
            let len = dd.DeviceName.iter().position(|&c| c == 0).unwrap_or(32);
            let mut name = dd.DeviceName[..len].to_vec();
            name.push(0);
            names.push(name);
        }
    }
    names
}

fn with_dc<T>(name: &[u16], f: impl FnOnce(HDC) -> T) -> Option<T> {
    // SAFETY: `name` is nul-terminated; the DC is deleted below
    let dc = unsafe {
        CreateDCW(
            std::ptr::null(),
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if dc.is_null() {
        return None;
    }
    let result = f(dc);
    // SAFETY: created above
    unsafe { DeleteDC(dc) };
    Some(result)
}

fn ramp_for(temp: u32) -> Box<Ramp> {
    let mut out = Box::new([0u16; 768]);
    for (c, channel) in ramp::ramps(256, temp).iter().enumerate() {
        for (i, &v) in channel.iter().enumerate() {
            // Never quite flat (blue is all zero below about 1900 K), which
            // some drivers refuse; the difference is invisible
            out[c * 256 + i] = v.max(i as u16);
        }
    }
    out
}

fn set_ramp(name: &[u16], ramp: &Ramp) -> bool {
    // SAFETY: the ramp is the 3 × 256 array the call expects
    with_dc(
        name,
        |dc| unsafe { SetDeviceGammaRamp(dc, ramp.as_ptr().cast()) } != 0,
    )
    .unwrap_or(false)
}

/// Whether Windows lets apps set ramps far from neutral
pub fn full_range() -> bool {
    reg_dword(HKEY_LOCAL_MACHINE, ICM_KEY, "GdiIcmGammaRange") == Some(FULL_RANGE)
}

/// Touched when the limit is lifted, to tell whether Windows has restarted
/// since
fn unlocked_marker() -> std::path::PathBuf {
    crate::config::runtime_dir().join("unlocked")
}

/// Whether the limit was lifted but Windows hasn't restarted yet
pub fn restart_pending() -> bool {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    // SAFETY: takes no arguments
    let uptime = Duration::from_millis(unsafe { GetTickCount64() });
    full_range()
        && crate::config::modified(&unlocked_marker())
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|since| since < uptime)
}

pub fn restart_windows() -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Not forced, so programs with unsaved work can still hold it up
    let status = std::process::Command::new("shutdown.exe")
        .args(["/r", "/t", "0"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("Windows refused"))
    }
}

/// Ask Windows (with an administrator prompt) to allow warmer colours; takes
/// effect after a restart
pub fn unlock_full_range() -> io::Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let args =
        format!(r#"add "HKLM\{ICM_KEY}" /v GdiIcmGammaRange /t REG_DWORD /d {FULL_RANGE} /f"#);
    let (verb, file, args) = (wide("runas"), wide("reg.exe"), wide(&args));
    // SAFETY: nul-terminated strings; no window handle needed
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            SW_HIDE,
        )
    };
    // Values above 32 mean the command started; give it a moment to finish
    if result as usize > 32 {
        let started = Instant::now();
        while !full_range() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if full_range() {
        crate::config::write_atomic(&unlocked_marker(), b"")
    } else {
        Err(io::Error::other("the change wasn't allowed"))
    }
}

impl WindowsGamma {
    pub fn new() -> io::Result<Self> {
        let mut me = Self {
            displays: Vec::new(),
            applied: None,
            last_set: Instant::now(),
            warmest: MIN_TEMP,
            retry: false,
        };
        me.find_displays();
        if me.displays.is_empty() {
            return Err(io::Error::other("no displays found"));
        }
        Ok(me)
    }

    /// Pick up displays plugged in since, saving their ramps (which may hold
    /// a calibration) before changing them
    fn find_displays(&mut self) {
        let names = attached_displays();
        self.displays.retain(|d| names.contains(&d.name));
        for name in names {
            if self.displays.iter().any(|d| d.name == name) {
                continue;
            }
            let original = with_dc(&name, |dc| {
                let mut ramp = Box::new([0u16; 768]);
                // SAFETY: the buffer is the 3 × 256 array the call fills
                let ok = unsafe { GetDeviceGammaRamp(dc, ramp.as_mut_ptr().cast()) } != 0;
                // A warm ramp is probably left over from a crash, not a
                // calibration worth keeping
                let warm = (ramp[767] as f64) < ramp[255] as f64 * 0.97;
                (ok && !warm).then_some(ramp)
            })
            .flatten();
            self.displays.push(Display { name, original });
        }
    }

    /// Set every display; false if any refused
    fn set_all(&mut self, temp: u32) -> bool {
        self.find_displays();
        let ramp = ramp_for(temp);
        let mut ok = true;
        for d in &self.displays {
            ok &= set_ramp(&d.name, &ramp);
        }
        self.last_set = Instant::now();
        ok
    }

    /// Windows refused `temp`: find the warmest colour it accepts
    fn find_warmest(&mut self, temp: u32) -> io::Result<u32> {
        let (mut refused, mut accepted) = (temp, NEUTRAL_TEMP);
        if !self.set_all(accepted) {
            return Err(io::Error::other(
                "Windows refused to change the display gamma",
            ));
        }
        while accepted - refused > 50 {
            let mid = round_temp((refused + accepted) / 2);
            if self.set_all(mid) {
                accepted = mid;
            } else {
                refused = mid;
            }
        }
        self.set_all(accepted);
        eprintln!(
            "libreflux: Windows limits how warm the screen can go ({accepted} K); \
             run `LibreFlux.exe unlock` to allow warmer colours"
        );
        Ok(accepted)
    }
}

impl Backend for WindowsGamma {
    fn name(&self) -> &'static str {
        "Windows display gamma"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let wanted = round_temp(temp);
        let retry = std::mem::take(&mut self.retry) && wanted < self.warmest;
        let temp = if retry {
            wanted
        } else {
            wanted.max(self.warmest)
        };
        if self.applied == Some(temp) {
            return Ok(());
        }
        let set = if self.set_all(temp) {
            if retry {
                self.warmest = MIN_TEMP;
            }
            temp
        } else if retry {
            // Still refused: back to the known limit, without searching
            // (and flickering) again
            self.set_all(self.warmest);
            self.warmest
        } else {
            let warmest = self.find_warmest(temp)?;
            self.warmest = warmest;
            warmest
        };
        self.applied = Some(set);
        Ok(())
    }

    fn tick(&mut self) {
        if let Some(temp) = self.applied
            && self.last_set.elapsed() >= REFRESH
        {
            self.set_all(temp);
        }
    }

    fn limit(&self) -> Option<u32> {
        (self.warmest > MIN_TEMP).then_some(self.warmest)
    }

    fn invalidate(&mut self) {
        self.applied = None;
        self.retry = true;
    }

    fn restore(&mut self) -> io::Result<()> {
        self.applied = None;
        let neutral = ramp_for(NEUTRAL_TEMP);
        for d in &self.displays {
            set_ramp(&d.name, d.original.as_deref().unwrap_or(&neutral));
        }
        Ok(())
    }
}
