//! The window's protocol state, the events it answers, and the repaint that puts a frame on screen.
//!
//! Every object the window creates uses `()` user data, so one [`Client`] answers all of them.
//! Only one window exists per connection: a second window is a second [`crate::run_window`] call.

use wayland_client::globals::{GlobalList, GlobalListContents};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::{
    Mode as DecorationMode, ZxdgToplevelDecorationV1,
};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};

use crate::keyboard::{
    CapabilityChange, Key, Keyboard, UiKeys, advertises_keyboard, capability_change,
};
use crate::shm::{BufferCache, paintable};
use crate::{KeyFlow, KeyFn, PaintFn, WindowError, WindowOptions, WindowSpec};

/// `wp_fractional_scale_v1` sends scales in 120ths: 120 is 1x, 180 is 1.5x.
const SCALE_ONE: u32 = 120;

/// Protocol state for one window. Owned by the event loop.
pub(crate) struct Client {
    pub(crate) window: Window,
    _seat: Option<WlSeat>,
    cursor_manager: Option<WpCursorShapeManagerV1>,
    pointer: Option<WlPointer>,
    pointer_shape: Option<WpCursorShapeDeviceV1>,
    /// Set when the compositor closes the window or the key callback asks for it; the loop returns
    /// after the current turn.
    pub(crate) exit: bool,
    /// A read failure from the event-source callback, reported by the loop.
    pub(crate) failure: Option<String>,
    /// The seat's keyboard: keymap, modifiers, and the object the window holds.
    keyboard: Keyboard<UiKeys>,
    /// Key presses decoded by the protocol callbacks, handed to `on_key` by the loop.
    pending_keys: Vec<Key>,
    on_key: Option<KeyFn>,
}

/// The toplevel surface and the pixels presented on it.
pub(crate) struct Window {
    surface: WlSurface,
    shm: WlShm,
    _toplevel: XdgToplevel,
    _decoration: Option<ZxdgToplevelDecorationV1>,
    _fractional: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
    /// Logical size: the configure's size, or the spec's until the compositor chooses one.
    width: u32,
    height: u32,
    scale_120: u32,
    /// The compositor has sent its first configure; a buffer may be attached only after it.
    configured: bool,
    /// The frame must be painted again. Stays set while every buffer is busy.
    dirty: bool,
    buffers: BufferCache,
    paint: PaintFn,
}

impl Client {
    /// Binds the globals the window needs and creates its surface. Optional globals only change
    /// how the frame is sized and decorated; their absence is not an error.
    pub(crate) fn new(
        globals: &GlobalList,
        qh: &QueueHandle<Self>,
        spec: WindowSpec,
        paint: PaintFn,
        options: WindowOptions,
    ) -> Result<Self, WindowError> {
        let WindowOptions { fullscreen, on_key } = options;
        let compositor: WlCompositor = globals
            .bind(qh, 4..=6, ())
            .map_err(|_| WindowError::MissingGlobal("wl_compositor"))?;
        let shm: WlShm = globals
            .bind(qh, 1..=1, ())
            .map_err(|_| WindowError::MissingGlobal("wl_shm"))?;
        let wm_base: XdgWmBase = globals
            .bind(qh, 1..=6, ())
            .map_err(|_| WindowError::MissingGlobal("xdg_wm_base"))?;
        let seat: Option<WlSeat> = globals.bind(qh, 1..=9, ()).ok();
        let fractional_manager: Option<WpFractionalScaleManagerV1> =
            globals.bind(qh, 1..=1, ()).ok();
        let viewporter: Option<WpViewporter> = globals.bind(qh, 1..=1, ()).ok();
        let decoration_manager: Option<ZxdgDecorationManagerV1> = globals.bind(qh, 1..=1, ()).ok();
        let cursor_manager: Option<WpCursorShapeManagerV1> = globals.bind(qh, 1..=1, ()).ok();

        let surface = compositor.create_surface(qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, qh, ());
        let toplevel = xdg.get_toplevel(qh, ());
        toplevel.set_title(spec.title);
        toplevel.set_app_id(spec.app_id);
        if fullscreen {
            // Before the first commit, so the compositor sizes the first configure to its output.
            toplevel.set_fullscreen(None);
        }
        let decoration = decoration_manager.map(|manager| {
            let decoration = manager.get_toplevel_decoration(&toplevel, qh, ());
            decoration.set_mode(DecorationMode::ServerSide);
            decoration
        });
        // A viewport is only useful with a fractional scale to render at, so both or neither.
        let (fractional, viewport) = match (fractional_manager, viewporter) {
            (Some(manager), Some(viewporter)) => (
                Some(manager.get_fractional_scale(&surface, qh, ())),
                Some(viewporter.get_viewport(&surface, qh, ())),
            ),
            _ => (None, None),
        };
        // The first commit carries no buffer. It asks the compositor for the initial configure.
        surface.commit();

        Ok(Self {
            window: Window {
                surface,
                shm,
                _toplevel: toplevel,
                _decoration: decoration,
                _fractional: fractional,
                viewport,
                width: spec.width,
                height: spec.height,
                scale_120: SCALE_ONE,
                configured: false,
                dirty: true,
                buffers: BufferCache::default(),
                paint,
            },
            _seat: seat,
            cursor_manager,
            pointer: None,
            pointer_shape: None,
            exit: false,
            failure: None,
            keyboard: Keyboard::default(),
            pending_keys: Vec::new(),
            on_key,
        })
    }

    /// Hands the key presses queued since the last turn to the owner, in order, then marks the window
    /// for a repaint. A `Close` stops the loop after this turn; keys after it are dropped.
    pub(crate) fn deliver_keys(&mut self) {
        let keys = std::mem::take(&mut self.pending_keys);
        let Some(on_key) = self.on_key.as_mut() else {
            return;
        };
        if keys.is_empty() {
            return;
        }
        for key in keys {
            if on_key(key) == KeyFlow::Close {
                self.exit = true;
                break;
            }
        }
        self.window.dirty = true;
    }

    /// Releases the keyboard the seat withdrew. Keys queued for it are dropped with it.
    fn release_keyboard(&mut self) {
        self.pending_keys.clear();
        if let Some(keyboard) = self.keyboard.drop_keyboard()
            && keyboard.version() >= 3
        {
            keyboard.release();
        }
    }

    /// Drops the pointer and its cursor device when the seat withdraws the pointer capability.
    fn release_pointer(&mut self) {
        if let Some(shape) = self.pointer_shape.take() {
            shape.destroy();
        }
        // `wl_pointer.release` exists from version 3; an older pointer is simply dropped.
        if let Some(pointer) = self.pointer.take()
            && pointer.version() >= 3
        {
            pointer.release();
        }
    }
}

impl Window {
    /// The buffer size and the scale to paint at. Without a viewport the buffer is the logical size
    /// and the scale is 1; with one, the buffer holds device pixels and the viewport maps it back.
    fn physical(&self) -> (u32, u32, f32) {
        match self.viewport {
            Some(_) => (
                scaled(self.width, self.scale_120),
                scaled(self.height, self.scale_120),
                self.scale_120 as f32 / SCALE_ONE as f32,
            ),
            None => (self.width, self.height, 1.0),
        }
    }

    /// Paints and attaches one frame when the window is configured and dirty. A frame that finds
    /// every buffer busy stays dirty, and the next buffer release comes back here.
    pub(crate) fn repaint(&mut self, qh: &QueueHandle<Client>) -> Result<(), WindowError> {
        if !self.configured || !self.dirty || !paintable(self.width, self.height) {
            return Ok(());
        }
        let (width, height, scale) = self.physical();
        let Some(slot) = self.buffers.acquire(&self.shm, qh, width, height)? else {
            return Ok(());
        };
        let frame = match (self.paint)(width, height, scale) {
            Ok(frame) => frame,
            Err(error) => {
                self.buffers.release_acquired(&slot);
                return Err(WindowError::Paint(error));
            }
        };
        if frame.width != width || frame.height != height {
            self.buffers.release_acquired(&slot);
            return Err(WindowError::Paint(format!(
                "frame is {}x{} but the buffer is {width}x{height}",
                frame.width, frame.height
            )));
        }
        if let Err(error) = self.buffers.write(&slot, &frame.pixels) {
            self.buffers.release_acquired(&slot);
            return Err(WindowError::Protocol(format!("write shm buffer: {error}")));
        }
        self.surface.attach(Some(&slot.buffer), 0, 0);
        self.surface
            .damage_buffer(0, 0, width as i32, height as i32);
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(self.width as i32, self.height as i32);
        }
        self.surface.commit();
        self.dirty = false;
        Ok(())
    }
}

/// A logical length in device pixels at `scale_120`, rounded to nearest.
fn scaled(logical: u32, scale_120: u32) -> u32 {
    ((u64::from(logical) * u64::from(scale_120) + u64::from(SCALE_ONE / 2)) / u64::from(SCALE_ONE))
        as u32
}

impl Dispatch<WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(Client: WlCompositor);
delegate_noop!(Client: WlShmPool);
delegate_noop!(Client: ignore WlShm);
delegate_noop!(Client: ignore WlSurface);
delegate_noop!(Client: ZxdgDecorationManagerV1);
delegate_noop!(Client: ignore ZxdgToplevelDecorationV1);
delegate_noop!(Client: WpFractionalScaleManagerV1);
delegate_noop!(Client: WpViewporter);
delegate_noop!(Client: WpViewport);
delegate_noop!(Client: WpCursorShapeManagerV1);
delegate_noop!(Client: WpCursorShapeDeviceV1);

impl Dispatch<WlBuffer, ()> for Client {
    fn event(
        state: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_buffer::Event::Release) {
            state.window.buffers.release(buffer);
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        shell: &XdgWmBase,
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

impl Dispatch<XdgSurface, ()> for Client {
    fn event(
        state: &mut Self,
        xdg: &XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            let window = &mut state.window;
            xdg.set_window_geometry(0, 0, window.width as i32, window.height as i32);
            xdg.ack_configure(serial);
            window.configured = true;
            window.dirty = true;
        }
    }
}

impl Dispatch<XdgToplevel, ()> for Client {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // A zero size means the compositor leaves the choice to the client: keep the spec's.
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0 && height > 0 {
                    state.window.width = width as u32;
                    state.window.height = height as u32;
                }
            }
            xdg_toplevel::Event::Close => state.exit = true,
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        if scale > 0 && scale != state.window.scale_120 {
            state.window.scale_120 = scale;
            state.window.dirty = true;
        }
    }
}

impl Dispatch<WlSeat, ()> for Client {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        if !capabilities.contains(Capability::Pointer) {
            state.release_pointer();
        } else if state.pointer.is_none() {
            let pointer = seat.get_pointer(qh, ());
            state.pointer_shape = state
                .cursor_manager
                .as_ref()
                .map(|manager| manager.get_pointer(&pointer, qh, ()));
            state.pointer = Some(pointer);
        }
        // The keyboard follows the same rule as the pointer: acquired when advertised, released when
        // withdrawn, so a replugged keyboard gets a fresh object.
        match capability_change(
            advertises_keyboard(capabilities),
            state.keyboard.has_keyboard(),
        ) {
            CapabilityChange::Acquire => {
                state.keyboard.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            CapabilityChange::Release => state.release_keyboard(),
            CapabilityChange::Keep => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for Client {
    fn event(
        state: &mut Self,
        keyboard: &WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Only the keyboard the window holds may feed it. A released keyboard can still send events on
        // a seat older than version 3, which has no release request to stop them.
        if !state
            .keyboard
            .keyboard
            .as_ref()
            .is_some_and(|held| held.id() == keyboard.id())
        {
            return;
        }
        let pending = &mut state.pending_keys;
        state.keyboard.handle(event, |key| pending.push(key));
    }
}

impl Dispatch<WlPointer, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Entering the window resets the cursor to the default shape. Shape changes come with the
        // input unit; until then the compositor's cursor is the only one the window sets.
        if let wl_pointer::Event::Enter { serial, .. } = event
            && let Some(shape) = &state.pointer_shape
        {
            shape.set_shape(serial, Shape::Default);
        }
    }
}
