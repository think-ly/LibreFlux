//! Display gamma through the `wlr-gamma-control` Wayland protocol (Sway,
//! Hyprland, niri, river, labwc and other wlroots-style compositors)
//!
//! The compositor puts the original gamma back when the controls are
//! destroyed or LibreFlux exits

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsFd;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output::WlOutput, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1;
use wayland_protocols_wlr::gamma_control::v1::client::zwlr_gamma_control_v1::{
    self, ZwlrGammaControlV1,
};

use super::{Backend, ramp, round_temp};
use crate::config::runtime_dir;

struct Output {
    /// The registry name of the `wl_output` global
    name: u32,
    output: WlOutput,
    control: ZwlrGammaControlV1,
    size: Option<usize>,
    failed: bool,
}

struct State {
    manager: ZwlrGammaControlManagerV1,
    outputs: Vec<Output>,
    /// Set when outputs appear, so the colour is applied to them too
    changed: bool,
}

impl State {
    fn add_output(
        &mut self,
        registry: &wl_registry::WlRegistry,
        name: u32,
        version: u32,
        qh: &QueueHandle<Self>,
    ) {
        let output: WlOutput = registry.bind(name, version.min(4), qh, ());
        let control = self.manager.get_gamma_control(&output, qh, name);
        self.outputs.push(Output {
            name,
            output,
            control,
            size: None,
            failed: false,
        });
        self.changed = true;
    }
}

pub struct WaylandGamma {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    applied: Option<u32>,
}

impl WaylandGamma {
    /// Fails if this isn't a Wayland session or the compositor doesn't
    /// offer gamma control
    pub fn new() -> io::Result<Self> {
        let conn = Connection::connect_to_env()
            .map_err(|e| io::Error::other(format!("not a Wayland session ({e})")))?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(io::Error::other)?;
        let qh = queue.handle();
        let manager: ZwlrGammaControlManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| io::Error::other("this compositor doesn't offer wlr-gamma-control"))?;
        let mut state = State {
            manager,
            outputs: Vec::new(),
            changed: false,
        };
        let outputs: Vec<(u32, u32)> = globals.contents().with_list(|list| {
            list.iter()
                .filter(|g| g.interface == "wl_output")
                .map(|g| (g.name, g.version))
                .collect()
        });
        for (name, version) in outputs {
            state.add_output(globals.registry(), name, version, &qh);
        }
        queue.roundtrip(&mut state).map_err(io::Error::other)?;
        if !state.outputs.is_empty() && state.outputs.iter().all(|o| o.failed) {
            return Err(io::Error::other(
                "another program is already controlling display gamma",
            ));
        }
        Ok(Self {
            conn,
            queue,
            state,
            applied: None,
        })
    }

    fn set_all(&mut self, temp: u32) -> io::Result<()> {
        let mut any = false;
        for o in self.state.outputs.iter().filter(|o| !o.failed) {
            let Some(size) = o.size else { continue };
            let file = ramp_file(size, temp)?;
            o.control.set_gamma(file.as_fd());
            any = true;
        }
        self.conn.flush().map_err(io::Error::other)?;
        if any || self.state.outputs.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other("no display accepted a gamma ramp"))
        }
    }
}

/// The three ramps in a file, as the protocol wants them; unlinked straight
/// away so only the descriptor remains
fn ramp_file(size: usize, temp: u32) -> io::Result<fs::File> {
    let dir = runtime_dir();
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("gamma-{}", std::process::id()));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    fs::remove_file(&path)?;
    let mut bytes = Vec::with_capacity(size * 6);
    for channel in ramp::ramps(size, temp) {
        for v in channel {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
    }
    file.write_all(&bytes)?;
    Ok(file)
}

impl Backend for WaylandGamma {
    fn name(&self) -> &'static str {
        "Wayland gamma"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) && !self.state.changed {
            return Ok(());
        }
        self.state.changed = false;
        self.set_all(temp)?;
        self.applied = Some(temp);
        Ok(())
    }

    fn tick(&mut self) {
        let _ = self.conn.flush();
        if let Some(guard) = self.queue.prepare_read() {
            // Non-blocking: returns at once if nothing is waiting
            let _ = guard.read();
        }
        let _ = self.queue.dispatch_pending(&mut self.state);
        if self.state.changed
            && let Some(t) = self.applied
        {
            self.applied = None;
            let _ = self.apply(t);
        }
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn restore(&mut self) -> io::Result<()> {
        for o in self.state.outputs.drain(..) {
            o.control.destroy();
            if o.output.version() >= 3 {
                o.output.release();
            }
        }
        self.applied = None;
        self.conn.flush().map_err(io::Error::other)
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == "wl_output" => {
                state.add_output(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(i) = state.outputs.iter().position(|o| o.name == name) {
                    state.outputs.remove(i).control.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(o) = state.outputs.iter_mut().find(|o| o.name == *name) else {
            return;
        };
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => {
                o.size = Some(size as usize);
                state.changed = true;
            }
            zwlr_gamma_control_v1::Event::Failed => o.failed = true,
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: ignore WlOutput);
wayland_client::delegate_noop!(State: ZwlrGammaControlManagerV1);
