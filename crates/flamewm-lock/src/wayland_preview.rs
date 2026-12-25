//! Nonlocking screensaver preview. Ordinary fullscreen xdg surfaces never acquire a session lock.
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::ribbons::{RibbonFrames, frame_interval};
use crate::settings::SaverConfig;
use crate::wayland::{BufferCache, rgba_to_wl_argb8888};

struct Surface {
    wl: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    top: xdg_toplevel::XdgToplevel,
    size: (u32, u32),
    pending_size: (u32, u32),
    configured: bool,
    ready: bool,
    frames: Option<RibbonFrames>,
    next: Instant,
}

struct Preview {
    surfaces: Vec<Surface>,
    shm: wl_shm::WlShm,
    buffers: BufferCache,
    saver: SaverConfig,
    started: Instant,
    done: bool,
}

impl Preview {
    fn paint(&mut self, qh: &QueueHandle<Self>) -> Result<(), String> {
        for (index, surface) in self.surfaces.iter_mut().enumerate() {
            if !surface.configured || !surface.ready {
                continue;
            }
            let now = Instant::now();
            let (width, height) = surface.size;
            if width == 0 || height == 0 {
                continue;
            }
            let interval = frame_interval(u64::from(width) * u64::from(height));
            if now >= surface.next {
                let Some(slot) = self
                    .buffers
                    .acquire(&self.shm, qh, width, height)
                    .map_err(|error| error.to_string())?
                else {
                    continue;
                };
                let frames = surface
                    .frames
                    .get_or_insert_with(|| RibbonFrames::new(width, height, &self.saver, now));
                let mut image = frames.frame(now);
                rgba_to_wl_argb8888(&mut image.pixels);
                if let Err(error) = self.buffers.write(&slot, &image.pixels) {
                    self.buffers.release_acquired(&slot);
                    return Err(error.to_string());
                }
                surface.wl.attach(Some(&slot.buffer), 0, 0);
                surface.wl.damage_buffer(0, 0, width as i32, height as i32);
                surface.next = now + interval;
            }
            // Even when throttled, request another compositor frame to resume at its cadence.
            surface.wl.frame(qh, index);
            surface.wl.commit();
            surface.ready = false;
        }
        Ok(())
    }

    fn dismiss_on_input(&mut self) {
        if self.started.elapsed() >= Duration::from_millis(500) {
            self.done = true;
        }
    }
}

/// Opens a preview on each advertised output; input or closing a window dismisses all of them.
pub fn run(saver: SaverConfig) -> Result<(), String> {
    let connection = Connection::connect_to_env().map_err(|error| error.to_string())?;
    let (globals, mut queue) =
        registry_queue_init::<Preview>(&connection).map_err(|error| error.to_string())?;
    let qh = queue.handle();
    let compositor = globals
        .bind::<wl_compositor::WlCompositor, _, _>(&qh, 4..=6, ())
        .map_err(|error| error.to_string())?;
    let shm = globals
        .bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ())
        .map_err(|error| error.to_string())?;
    let shell = globals
        .bind::<xdg_wm_base::XdgWmBase, _, _>(&qh, 1..=6, ())
        .map_err(|error| error.to_string())?;
    // The seat creates input resources on its capabilities event.
    let _seat = globals.bind::<wl_seat::WlSeat, _, _>(&qh, 1..=9, ()).ok();
    let outputs: Vec<_> = globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|global| global.interface == "wl_output")
        .map(|global| {
            globals.registry().bind::<wl_output::WlOutput, _, _>(
                global.name,
                global.version.min(4),
                &qh,
                (),
            )
        })
        .collect();
    let targets: Vec<_> = if outputs.is_empty() {
        vec![None]
    } else {
        outputs.iter().map(Some).collect()
    };
    let started = Instant::now();
    let mut state = Preview {
        surfaces: Vec::new(),
        shm,
        buffers: BufferCache::default(),
        saver,
        started,
        done: false,
    };
    for (index, output) in targets.into_iter().enumerate() {
        let wl = compositor.create_surface(&qh, ());
        let xdg = shell.get_xdg_surface(&wl, &qh, index);
        let top = xdg.get_toplevel(&qh, index);
        top.set_app_id("org.arkflame.FlameWM.ScreensaverPreview".into());
        top.set_title("FlameWM screensaver preview".into());
        top.set_fullscreen(output);
        wl.commit();
        state.surfaces.push(Surface {
            wl,
            xdg,
            top,
            size: (0, 0),
            pending_size: (0, 0),
            configured: false,
            ready: false,
            frames: None,
            next: started,
        });
    }
    while !state.done {
        queue
            .blocking_dispatch(&mut state)
            .map_err(|error| error.to_string())?;
        if !state.done {
            state.paint(&qh)?;
            connection.flush().map_err(|error| error.to_string())?;
        }
    }
    for surface in state.surfaces {
        surface.top.destroy();
        surface.xdg.destroy();
        surface.wl.destroy();
    }
    let _ = connection.flush();
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Preview {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_events {
    ($($module:ident::$ty:ident),* $(,)?) => {$(
        impl Dispatch<$module::$ty, ()> for Preview {
            fn event(_: &mut Self, _: &$module::$ty, _: $module::Event, (): &(),
                _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
ignore_events!(
    wl_compositor::WlCompositor,
    wl_surface::WlSurface,
    wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
    wl_output::WlOutput
);

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Preview {
    fn event(
        _: &mut Self,
        shell: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, usize> for Preview {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                let surface = &mut state.surfaces[*index];
                if width > 0 && height > 0 {
                    surface.pending_size = (width as u32, height as u32);
                }
            }
            xdg_toplevel::Event::Close => state.done = true,
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, usize> for Preview {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            let surface = &mut state.surfaces[*index];
            let size = if surface.pending_size == (0, 0) {
                (1280, 720)
            } else {
                surface.pending_size
            };
            if size != surface.size {
                surface.size = size;
                surface.frames = None;
                surface.next = Instant::now();
            }
            surface.configured = true;
            surface.ready = true;
        }
    }
}

impl Dispatch<wl_callback::WlCallback, usize> for Preview {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.surfaces[*index].ready = true;
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Preview {
    fn event(
        state: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_buffer::Event::Release) {
            state.buffers.release(buffer);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Preview {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
            if caps.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Preview {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(
            event,
            wl_keyboard::Event::Key {
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            }
        ) {
            state.dismiss_on_input();
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Preview {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(
            event,
            wl_pointer::Event::Motion { .. } | wl_pointer::Event::Button { .. }
        ) {
            state.dismiss_on_input();
        }
    }
}
