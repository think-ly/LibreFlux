//! Display gamma on GNOME, through Mutter's `org.gnome.Mutter.DisplayConfig`
//! D-Bus API (the same call GNOME's colour support uses); works on Wayland
//! and X11

use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

use super::{Backend, ramp, round_temp};
use crate::colour::NEUTRAL_TEMP;

/// Check the ramps this often, and set them again if a monitor was plugged
/// in or something else changed them
const REFRESH: Duration = Duration::from_secs(1);
/// Wait at least this long for someone else's ramp changes to start and
/// finish, and give up waiting after the limit
const SETTLE_MIN: Duration = Duration::from_millis(600);
const SETTLE_LIMIT: Duration = Duration::from_secs(8);
/// Unchanged readings in a row (one per tick) that count as settled
const SETTLED_READINGS: u32 = 3;

type Props = HashMap<String, OwnedValue>;
type CrtcInfo = (u32, i64, i32, i32, i32, i32, i32, u32, Vec<u32>, Props);
type OutputInfo = (u32, i64, i32, Vec<u32>, String, Vec<u32>, Vec<u32>, Props);
type ModeInfo = (u32, i64, u32, u32, f64, u32);
type Resources = (u32, Vec<CrtcInfo>, Vec<OutputInfo>, Vec<ModeInfo>, i32, i32);
type Ramps = (Vec<u16>, Vec<u16>, Vec<u16>);

struct Settling {
    since: Instant,
    last: Option<Ramps>,
    unchanged: u32,
}

pub struct MutterGamma {
    proxy: Proxy<'static>,
    serial: u32,
    /// Active CRTCs and their gamma sizes
    crtcs: Vec<(u32, usize)>,
    applied: Option<u32>,
    last_check: Instant,
    /// Someone else is changing the ramps (Night Light fades out over a
    /// couple of seconds when it's turned off): since when, and the ramps
    /// last seen; LibreFlux sets its own once they stop changing, rather
    /// than fight and flicker
    settling: Option<Settling>,
}

fn err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl MutterGamma {
    pub fn new() -> io::Result<Self> {
        let conn = Connection::session().map_err(err)?;
        let proxy = Proxy::new(
            &conn,
            "org.gnome.Mutter.DisplayConfig",
            "/org/gnome/Mutter/DisplayConfig",
            "org.gnome.Mutter.DisplayConfig",
        )
        .map_err(err)?;
        let mut me = Self {
            proxy,
            serial: 0,
            crtcs: Vec::new(),
            applied: None,
            last_check: Instant::now(),
            settling: None,
        };
        me.refresh()
            .map_err(|e| io::Error::other(format!("Mutter's display API isn't available ({e})")))?;
        if me.crtcs.is_empty() {
            return Err(err("no displays support gamma"));
        }
        Ok(me)
    }

    fn refresh(&mut self) -> io::Result<()> {
        let (serial, crtcs, ..): Resources = self.proxy.call("GetResources", &()).map_err(err)?;
        self.serial = serial;
        self.crtcs.clear();
        // A CRTC with no current mode isn't driving a screen
        for crtc in crtcs {
            let (id, mode) = (crtc.0, crtc.6);
            if mode < 0 {
                continue;
            }
            let (r, ..): Ramps = self
                .proxy
                .call("GetCrtcGamma", &(serial, id))
                .map_err(err)?;
            if r.len() > 1 {
                self.crtcs.push((id, r.len()));
            }
        }
        Ok(())
    }

    fn set_all(&mut self, temp: u32) -> io::Result<()> {
        let result = self.try_set_all(temp);
        if result.is_err() {
            // Usually the displays changed and the serial is stale
            self.refresh()?;
            return self.try_set_all(temp);
        }
        result
    }

    fn current(&self) -> Option<Ramps> {
        let &(id, _) = self.crtcs.first()?;
        self.proxy.call("GetCrtcGamma", &(self.serial, id)).ok()
    }

    fn start_settling(&mut self) {
        self.settling = Some(Settling {
            since: Instant::now(),
            last: self.current(),
            unchanged: 0,
        });
    }

    /// While settling: set the ramps once they've held still for a while
    fn settle(&mut self, temp: u32) {
        let Some(mut s) = self.settling.take() else {
            return;
        };
        let now = self.current();
        if now.is_some() && now == s.last {
            s.unchanged += 1;
        } else {
            s.unchanged = 0;
            s.last = now;
        }
        let settled = s.unchanged >= SETTLED_READINGS && s.since.elapsed() >= SETTLE_MIN;
        if settled || s.since.elapsed() >= SETTLE_LIMIT {
            let _ = self.set_all(temp);
            self.last_check = Instant::now();
        } else {
            self.settling = Some(s);
        }
    }

    /// Whether every display still has the ramps for `temp`
    fn still_set(&self, temp: u32) -> bool {
        self.crtcs.iter().all(|&(id, size)| {
            let want = ramp::ramps(size, temp);
            self.proxy
                .call::<_, _, Ramps>("GetCrtcGamma", &(self.serial, id))
                .is_ok_and(|(r, g, b)| [r, g, b] == want)
        })
    }

    fn try_set_all(&mut self, temp: u32) -> io::Result<()> {
        for &(id, size) in &self.crtcs {
            let [r, g, b] = ramp::ramps(size, temp);
            self.proxy
                .call::<_, _, ()>("SetCrtcGamma", &(self.serial, id, r, g, b))
                .map_err(err)?;
        }
        self.last_check = Instant::now();
        Ok(())
    }
}

impl Backend for MutterGamma {
    fn name(&self) -> &'static str {
        "GNOME display gamma"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) {
            return Ok(());
        }
        // Mid-settle, the new colour is set once the ramps hold still
        if self.settling.is_none() {
            self.set_all(temp)?;
        }
        self.applied = Some(temp);
        Ok(())
    }

    fn replaces_night_light(&self) -> bool {
        true
    }

    fn night_light_changed(&mut self) {
        self.start_settling();
    }

    fn tick(&mut self) {
        let Some(temp) = self.applied else { return };
        if self.settling.is_some() {
            self.settle(temp);
        } else if self.last_check.elapsed() >= REFRESH {
            self.last_check = Instant::now();
            if !self.still_set(temp) {
                // Changed by someone else, who may not be done yet
                self.start_settling();
            }
        }
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn restore(&mut self) -> io::Result<()> {
        self.applied = None;
        self.settling = None;
        self.set_all(NEUTRAL_TEMP)
    }
}
