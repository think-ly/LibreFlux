//! Display gamma on macOS through Core Graphics transfer tables, the way
//! f.lux does it, on every active display
//!
//! macOS puts the displays' own colour profiles back when LibreFlux exits, and
//! after sleep or a display change, so the tables are set again now and then

use std::io;
use std::time::{Duration, Instant};

use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayRestoreColorSyncSettings, CGError, CGGetActiveDisplayList,
    CGSetDisplayTransferByTable,
};

use super::{Backend, ramp, round_temp};

/// Set the tables again this often (cheap, and quick to undo a reset)
const REFRESH: Duration = Duration::from_secs(5);
const TABLE_SIZE: usize = 256;

pub struct MacGamma {
    applied: Option<u32>,
    last_set: Instant,
}

fn active_displays() -> Vec<CGDirectDisplayID> {
    let mut ids = [0 as CGDirectDisplayID; 32];
    let mut count = 0u32;
    // SAFETY: the buffer holds the number of entries passed in
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err != CGError::Success {
        return Vec::new();
    }
    ids[..count as usize].to_vec()
}

/// Set every display; false if any refused
fn set_all(temp: u32) -> bool {
    let [r, g, b] = ramp::ramps(TABLE_SIZE, temp)
        .map(|c| c.iter().map(|&v| v as f32 / 65535.0).collect::<Vec<f32>>());
    let mut ok = true;
    for id in active_displays() {
        // SAFETY: three tables of `TABLE_SIZE` entries each
        let err = unsafe {
            CGSetDisplayTransferByTable(id, TABLE_SIZE as u32, r.as_ptr(), g.as_ptr(), b.as_ptr())
        };
        ok &= err == CGError::Success;
    }
    ok
}

impl MacGamma {
    pub fn new() -> io::Result<Self> {
        if active_displays().is_empty() {
            return Err(io::Error::other("no displays found"));
        }
        Ok(Self {
            applied: None,
            last_set: Instant::now(),
        })
    }
}

impl Backend for MacGamma {
    fn name(&self) -> &'static str {
        "macOS display gamma"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) {
            return Ok(());
        }
        if !set_all(temp) {
            return Err(io::Error::other(
                "macOS refused to change the display gamma",
            ));
        }
        self.applied = Some(temp);
        self.last_set = Instant::now();
        Ok(())
    }

    fn tick(&mut self) {
        if let Some(temp) = self.applied
            && self.last_set.elapsed() >= REFRESH
        {
            set_all(temp);
            self.last_set = Instant::now();
        }
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn restore(&mut self) -> io::Result<()> {
        self.applied = None;
        // Back to each display's colour profile
        CGDisplayRestoreColorSyncSettings();
        Ok(())
    }
}
