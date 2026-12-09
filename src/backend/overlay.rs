//! A warm, click-through overlay over each screen (wlr-layer-shell), for
//! compositors with no night light and no gamma control, such as COSMIC
//!
//! Blending can't truly shift colours the way gamma does: whites come out
//! right, but dark areas pick up a slight tint

use std::io;

use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    registry_handlers,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, EventQueue, QueueHandle};

use super::{Backend, ramp, round_temp};

/// The strongest the overlay gets, so the screen never goes too dark
const MAX_ALPHA: f64 = 0.75;

struct Tint {
    output: wl_output::WlOutput,
    layer: LayerSurface,
    size: (u32, u32),
    configured: bool,
    dirty: bool,
}

struct State {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    tints: Vec<Tint>,
    /// Premultiplied ARGB, as written to the buffers
    pixel: [u8; 4],
}

impl State {
    fn cover(&mut self, output: wl_output::WlOutput, qh: &QueueHandle<Self>) {
        let surface = self.compositor.create_surface(qh);
        // An empty input region: clicks and touches go straight through
        if let Ok(region) = Region::new(&self.compositor) {
            surface.set_input_region(Some(region.wl_region()));
        }
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("libreflux"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.tints.push(Tint {
            output,
            layer,
            size: (0, 0),
            configured: false,
            dirty: true,
        });
    }

    fn draw(&mut self) {
        for t in self.tints.iter_mut().filter(|t| t.configured && t.dirty) {
            let (w, h) = t.size;
            if w == 0 || h == 0 {
                continue;
            }
            let Ok((buffer, canvas)) =
                self.pool
                    .create_buffer(w as i32, h as i32, w as i32 * 4, wl_shm::Format::Argb8888)
            else {
                continue;
            };
            let px = u32::from_be_bytes(self.pixel).to_le_bytes();
            for chunk in canvas.as_chunks_mut::<4>().0 {
                chunk.copy_from_slice(&px);
            }
            let surface = t.layer.wl_surface();
            surface.damage_buffer(0, 0, w as i32, h as i32);
            if buffer.attach_to(surface).is_ok() {
                t.layer.commit();
                t.dirty = false;
            }
        }
    }
}

/// The overlay colour (premultiplied ARGB) that turns white into the colour
/// of `temp`: blue is cut by the alpha, and green and red are topped up by
/// the overlay's own colour
fn overlay_pixel(temp: u32) -> [u8; 4] {
    let [r, g, b] = ramp::whitepoint(temp);
    let alpha = (1.0 - b).clamp(0.0, MAX_ALPHA);
    if alpha < 0.002 {
        return [0, 0, 0, 0];
    }
    let colour = |target: f64| ((target - (1.0 - alpha)) / alpha).clamp(0.0, 1.0);
    let premul = |c: f64| (c * alpha * 255.0).round() as u8;
    [
        (alpha * 255.0).round() as u8,
        premul(colour(r)),
        premul(colour(g)),
        0,
    ]
}

pub struct Overlay {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    applied: Option<u32>,
}

impl Overlay {
    pub fn new() -> io::Result<Self> {
        let err = |e: &dyn std::fmt::Display| io::Error::other(e.to_string());
        let conn = Connection::connect_to_env()
            .map_err(|e| err(&format!("not a Wayland session ({e})")))?;
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| err(&e))?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh).map_err(|e| err(&e))?;
        let layer_shell = LayerShell::bind(&globals, &qh)
            .map_err(|_| io::Error::other("this compositor doesn't offer wlr-layer-shell"))?;
        let shm = Shm::bind(&globals, &qh).map_err(|e| err(&e))?;
        let pool = SlotPool::new(4 * 1024 * 1024, &shm).map_err(|e| err(&e))?;
        let mut state = State {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &qh),
            compositor,
            layer_shell,
            shm,
            pool,
            tints: Vec::new(),
            pixel: [0; 4],
        };
        // Learn about the outputs (new_output covers them as they appear)
        queue.roundtrip(&mut state).map_err(|e| err(&e))?;
        queue.roundtrip(&mut state).map_err(|e| err(&e))?;
        Ok(Self {
            conn,
            queue,
            state,
            applied: None,
        })
    }

    fn pump(&mut self) {
        let _ = self.conn.flush();
        if let Some(guard) = self.queue.prepare_read() {
            // Non-blocking: returns at once if nothing is waiting
            let _ = guard.read();
        }
        let _ = self.queue.dispatch_pending(&mut self.state);
        self.state.draw();
        let _ = self.conn.flush();
    }
}

impl Backend for Overlay {
    fn name(&self) -> &'static str {
        "screen overlay"
    }

    fn apply(&mut self, temp: u32) -> io::Result<()> {
        let temp = round_temp(temp);
        if self.applied == Some(temp) {
            return Ok(());
        }
        self.state.pixel = overlay_pixel(temp);
        for t in &mut self.state.tints {
            t.dirty = true;
        }
        self.pump();
        self.applied = Some(temp);
        Ok(())
    }

    fn tick(&mut self) {
        self.pump();
    }

    fn invalidate(&mut self) {
        self.applied = None;
    }

    fn restore(&mut self) -> io::Result<()> {
        self.state.tints.clear();
        self.applied = None;
        self.conn.flush().map_err(io::Error::other)
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.cover(output, qh);
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.tints.retain(|t| t.output != output);
    }
}

impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.tints.retain(|t| &t.layer != layer);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(t) = self.tints.iter_mut().find(|t| &t.layer == layer) {
            t.size = configure.new_size;
            t.configured = true;
            t.dirty = true;
        }
        self.draw();
    }
}

impl ShmHandler for State {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(State);
delegate_output!(State);
delegate_shm!(State);
delegate_layer!(State);
delegate_registry!(State);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colour::NEUTRAL_TEMP;

    #[test]
    fn neutral_is_invisible() {
        assert_eq!(overlay_pixel(NEUTRAL_TEMP), [0, 0, 0, 0]);
    }

    #[test]
    fn warm_overlay_turns_white_into_the_target_colour() {
        for temp in [4500, 3000, 2000] {
            let [a, r, g, _] = overlay_pixel(temp).map(|v| v as f64 / 255.0);
            let [tr, tg, tb] = ramp::whitepoint(temp);
            // White under a premultiplied overlay: out = colour + (1 - alpha) * 1
            let out = [r + (1.0 - a), g + (1.0 - a), 1.0 - a];
            if 1.0 - tb <= MAX_ALPHA {
                for (o, t) in out.iter().zip([tr, tg, tb]) {
                    assert!(
                        (o - t).abs() < 0.02,
                        "{temp} K: got {out:?}, want {:?}",
                        [tr, tg, tb]
                    );
                }
            }
        }
    }
}
