//! Display gamma through X11 RandR, for X11 sessions with no desktop night
//! light; under Wayland this would only affect XWayland, so it isn't used there

use std::io;

use x11rb::connection::Connection;
use x11rb::protocol::randr::{ConnectionExt as _, Crtc};
use x11rb::rust_connection::RustConnection;

use super::{Backend, ramp, round_temp};
use crate::colour::NEUTRAL_TEMP;

struct CrtcGamma {
    crtc: Crtc,
    size: usize,
    /// Put back on quit: what the display had, unless that was LibreFlux's
    original: [Vec<u16>; 3],
}

pub struct X11Gamma {
    conn: RustConnection,
    crtcs: Vec<CrtcGamma>,
    applied: Option<u32>,
}

fn err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl X11Gamma {
    pub fn new() -> io::Result<Self> {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Err(io::Error::other(
                "a Wayland session (X11 gamma would only affect XWayland)",
            ));
        }
        let (conn, screen) = x11rb::connect(None).map_err(err)?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| err("no X screen"))?
            .root;
        let resources = conn
            .randr_get_screen_resources_current(root)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let mut crtcs = Vec::new();
        for crtc in resources.crtcs {
            let info = conn
                .randr_get_crtc_info(crtc, resources.config_timestamp)
                .map_err(err)?
                .reply()
                .map_err(err)?;
            if info.outputs.is_empty() {
                continue;
            }
            let size = conn
                .randr_get_crtc_gamma_size(crtc)
                .map_err(err)?
                .reply()
                .map_err(err)?
                .size as usize;
            let g = conn
                .randr_get_crtc_gamma(crtc)
                .map_err(err)?
                .reply()
                .map_err(err)?;
            if size > 1 {
                let warm = match (g.red.last(), g.blue.last()) {
                    (Some(&r), Some(&b)) => ramp::looks_warm(r, b),
                    _ => true,
                };
                let original = if warm || g.red.len() != size {
                    ramp::ramps(size, NEUTRAL_TEMP)
                } else {
                    [g.red, g.green, g.blue]
                };
                crtcs.push(CrtcGamma {
                    crtc,
                    size,
                    original,
                });
            }
        }
        if crtcs.is_empty() {
            return Err(err("no display supports gamma ramps"));
        }
        Ok(Self {
            conn,
            crtcs,
            applied: None,
        })
    }
}

impl Backend for X11Gamma {
    fn name(&self) -> &'static str {
        "X11 gamma"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) {
            return Ok(());
        }
        for c in &self.crtcs {
            let [r, g, b] = ramp::ramps(c.size, temp);
            self.conn
                .randr_set_crtc_gamma(c.crtc, &r, &g, &b)
                .map_err(err)?;
        }
        self.conn.flush().map_err(err)?;
        self.applied = Some(temp);
        Ok(())
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn restore(&mut self) -> io::Result<()> {
        for c in &self.crtcs {
            let [r, g, b] = &c.original;
            self.conn
                .randr_set_crtc_gamma(c.crtc, r, g, b)
                .map_err(err)?
                // Waits until it's done: the X server can drop requests still
                // on their way when LibreFlux exits
                .check()
                .map_err(err)?;
        }
        self.applied = None;
        Ok(())
    }
}
