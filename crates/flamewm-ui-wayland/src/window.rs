//! The windows' protocol state, the events they answer, and the repaints that put frames on screen.
//!
//! One [`Client`] owns every window of a connection. Each window is keyed by an [`OutputId`]: the
//! registry name of the output it is fullscreen on, or [`SINGLE_KEY`] for the one window of
//! [`crate::run_window`]. The objects a window creates carry its key as user data, so an event finds
//! its window directly. A buffer release goes to the window whose cache owns that buffer.

use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalList, GlobalListContents};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::{self, Axis, ButtonState, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::protocol::wl_touch::{self, WlTouch};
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
    CapabilityChange, Key, Keyboard, UiKeys, advertises_keyboard, capability_change, repeats,
};
use crate::shm::{BufferCache, paintable};
use crate::{
    ClickFn, Frame, HitFn, KeyFlow, KeyFn, OutputId, OutputPaintFn, OutputWindowOptions,
    PointerPoint, ReleaseFn, ScrollDelta, ScrollFn, Tick, TimerFn, WindowError, WindowSpec,
};

/// `wp_fractional_scale_v1` sends scales in 120ths: 120 is 1x, 180 is 1.5x.
const SCALE_ONE: u32 = 120;

/// The key of the one window [`crate::run_window`] opens. No output has registry name 0.
const SINGLE_KEY: OutputId = 0;

/// `BTN_LEFT` from linux/input-event-codes.h: the only button the window reports.
const BTN_LEFT: u32 = 0x110;

/// Logical pixels one wheel notch scrolls. The X11 window uses the same step.
const WHEEL_SCROLL_STEP: f64 = 72.0;

/// `axis_value120` counts 120 per notch, so a value of 120 is one detent.
const VALUE120_PER_NOTCH: f64 = 120.0;

/// The globals every window is built from, bound once when the connection starts.
struct Globals {
    compositor: WlCompositor,
    shm: WlShm,
    wm_base: XdgWmBase,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    decoration_manager: Option<ZxdgDecorationManagerV1>,
    cursor_manager: Option<WpCursorShapeManagerV1>,
}

/// The pointer's last position over a window, in that window's logical units.
#[derive(Clone, Copy)]
struct Hover {
    key: OutputId,
    x: f64,
    y: f64,
}

/// One axis's scroll within the pointer frame being collected.
#[derive(Clone, Copy, Default)]
struct AxisScroll {
    /// Smooth distance from the `axis` event, in logical pixels.
    pixels: f64,
    /// Detents from `axis_value120`, 120 per notch (version 8 and later).
    value120: Option<i32>,
    /// Detents from the older `axis_discrete`, used only when no `value120` came.
    discrete: Option<i32>,
}

/// The vertical and horizontal scroll collected until the pointer frame ends.
#[derive(Clone, Copy, Default)]
struct PointerScroll {
    vertical: AxisScroll,
    horizontal: AxisScroll,
}

/// Protocol state for the connection. Owned by the event loop.
pub(crate) struct Client {
    windows: Vec<Window>,
    globals: Globals,
    /// One window per output (true), or the single window of `run_window` (false).
    per_output: bool,
    spec: WindowSpec,
    fullscreen: bool,
    /// Connected outputs as (registry name, object). Filled only when `per_output`.
    outputs: Vec<(OutputId, WlOutput)>,
    paint: OutputPaintFn,
    _seat: Option<WlSeat>,
    pointer: Option<WlPointer>,
    pointer_shape: Option<WpCursorShapeDeviceV1>,
    /// The window under the pointer and where the pointer is over it.
    hover: Option<Hover>,
    /// Serial of the latest pointer enter. A cursor-shape request must quote it.
    enter_serial: u32,
    /// Whether the hand cursor shows, so a motion event sends a request only on a change.
    hand_cursor: bool,
    /// Set when the compositor closes a window or the key callback asks for it; the loop returns
    /// after the current turn.
    pub(crate) exit: bool,
    /// A read failure from the event-source callback, reported by the loop.
    pub(crate) failure: Option<String>,
    /// The seat's keyboard: keymap, modifiers, and the object the window holds.
    keyboard: Keyboard<UiKeys>,
    /// Key presses decoded by the protocol callbacks, handed to `on_key` by the loop.
    pending_keys: Vec<Key>,
    /// The held key that repeats: its keycode, the key, and when it is next due.
    held: Option<(u32, Key, Instant)>,
    /// Keys per second and the delay before the first repeat, as the compositor asks.
    repeat: (i32, i32),
    /// Left-button presses and touch-downs over a window, handed to `on_click` by the loop.
    pending_clicks: Vec<PointerPoint>,
    /// Left-button releases and touch-ups since the last turn, handed to `on_release` by the loop.
    pending_releases: u32,
    /// Wheel scrolls completed by a pointer frame, handed to `on_scroll` by the loop, with the point
    /// they happened at.
    pending_scrolls: Vec<(PointerPoint, ScrollDelta)>,
    /// The scroll the current pointer frame has collected so far.
    scroll: PointerScroll,
    /// The seat's touch device, acquired when advertised like the pointer.
    touch: Option<WlTouch>,
    /// The touch point that acts as the left button: its id and the surface it went down on. It ends
    /// with its Up or Cancel, with the device, or when its surface is gone (see `touch_is_live`).
    touch_point: Option<(i32, ObjectId)>,
    /// When `on_timer` next needs a call, as its last [`Tick`] said.
    timer_next: Option<Instant>,
    on_key: Option<KeyFn>,
    on_click: Option<ClickFn>,
    on_release: Option<ReleaseFn>,
    on_scroll: Option<ScrollFn>,
    on_timer: Option<TimerFn>,
    is_clickable: Option<HitFn>,
}

/// One toplevel surface and the pixels presented on it.
pub(crate) struct Window {
    key: OutputId,
    surface: WlSurface,
    shm: WlShm,
    xdg: XdgSurface,
    toplevel: XdgToplevel,
    decoration: Option<ZxdgToplevelDecorationV1>,
    fractional: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
    /// Logical size: the configure's size, or the spec's until the compositor chooses one.
    width: u32,
    height: u32,
    scale_120: u32,
    /// Integer buffer scale for a window without a viewport: the output's `wl_output.scale`, or the
    /// surface's `preferred_buffer_scale` when the compositor sends one. Always at least 1.
    integer_scale: i32,
    /// `preferred_buffer_scale` has set `integer_scale`, so output scales no longer change it.
    scale_from_surface: bool,
    /// The compositor has sent its first configure; a buffer may be attached only after it.
    configured: bool,
    /// The frame must be painted again. Stays set while every buffer is busy.
    dirty: bool,
    buffers: BufferCache,
}

impl Client {
    /// Binds the globals the windows need and creates the windows: one for `run_window`, or one per
    /// output advertised now when `per_output`. Optional globals only change how the frame is sized,
    /// decorated, or cursored; their absence is not an error.
    pub(crate) fn new(
        globals: &GlobalList,
        qh: &QueueHandle<Self>,
        spec: WindowSpec,
        paint: OutputPaintFn,
        options: OutputWindowOptions,
        per_output: bool,
    ) -> Result<Self, WindowError> {
        let OutputWindowOptions {
            fullscreen,
            on_key,
            on_click,
            on_release,
            on_scroll,
            on_timer,
            is_clickable,
        } = options;
        let bound = Globals {
            compositor: globals
                .bind(qh, 4..=6, ())
                .map_err(|_| WindowError::MissingGlobal("wl_compositor"))?,
            shm: globals
                .bind(qh, 1..=1, ())
                .map_err(|_| WindowError::MissingGlobal("wl_shm"))?,
            wm_base: globals
                .bind(qh, 1..=6, ())
                .map_err(|_| WindowError::MissingGlobal("xdg_wm_base"))?,
            fractional_manager: globals.bind(qh, 1..=1, ()).ok(),
            viewporter: globals.bind(qh, 1..=1, ()).ok(),
            decoration_manager: globals.bind(qh, 1..=1, ()).ok(),
            cursor_manager: globals.bind(qh, 1..=1, ()).ok(),
        };
        let seat: Option<WlSeat> = globals.bind(qh, 1..=9, ()).ok();
        let mut client = Self {
            windows: Vec::new(),
            globals: bound,
            per_output,
            spec,
            fullscreen,
            outputs: Vec::new(),
            paint,
            _seat: seat,
            pointer: None,
            pointer_shape: None,
            hover: None,
            enter_serial: 0,
            hand_cursor: false,
            exit: false,
            failure: None,
            keyboard: Keyboard::default(),
            pending_keys: Vec::new(),
            held: None,
            repeat: (25, 600),
            pending_clicks: Vec::new(),
            pending_releases: 0,
            pending_scrolls: Vec::new(),
            scroll: PointerScroll::default(),
            touch: None,
            touch_point: None,
            timer_next: None,
            on_key,
            on_click,
            on_release,
            on_scroll,
            on_timer,
            is_clickable,
        };
        if per_output {
            // Outputs advertised before the connection started come from the registry snapshot.
            // Outputs that appear later arrive as registry events.
            let advertised: Vec<(OutputId, u32)> = globals.contents().with_list(|list| {
                list.iter()
                    .filter(|global| global.interface == WlOutput::interface().name)
                    .map(|global| (global.name, global.version))
                    .collect()
            });
            for (name, version) in advertised {
                client.add_output(globals.registry(), name, version, qh);
            }
        } else {
            let window = Window::new(
                &client.globals,
                qh,
                &client.spec,
                SINGLE_KEY,
                None,
                fullscreen,
            );
            client.windows.push(window);
        }
        Ok(client)
    }

    /// Binds a newly advertised output and gives it a window fullscreen on that output.
    fn add_output(
        &mut self,
        registry: &WlRegistry,
        name: OutputId,
        version: u32,
        qh: &QueueHandle<Self>,
    ) {
        if self.outputs.iter().any(|(known, _)| *known == name) {
            return;
        }
        // Version 4 adds names and descriptions the window does not use; the object is what it needs.
        // The output carries its registry name, so its `scale` event finds the window on it.
        let output: WlOutput = registry.bind(name, version.clamp(1, 4), qh, name);
        let window = Window::new(
            &self.globals,
            qh,
            &self.spec,
            name,
            Some(&output),
            self.fullscreen,
        );
        self.windows.push(window);
        self.outputs.push((name, output));
    }

    /// Destroys the window on a removed output, and forgets the pointer and clicks that were on it.
    fn remove_output(&mut self, name: OutputId) {
        let Some(index) = self.outputs.iter().position(|(known, _)| *known == name) else {
            return;
        };
        let (_, output) = self.outputs.swap_remove(index);
        // `wl_output.release` exists from version 3; an older object is simply dropped.
        if output.version() >= 3 {
            output.release();
        }
        let (gone, kept): (Vec<Window>, Vec<Window>) = std::mem::take(&mut self.windows)
            .into_iter()
            .partition(|window| window.key == name);
        self.windows = kept;
        for window in gone {
            window.destroy();
        }
        if self.hover.is_some_and(|hover| hover.key == name) {
            self.hover = None;
            self.hand_cursor = false;
        }
        self.pending_clicks.retain(|click| click.output != name);
        self.pending_scrolls
            .retain(|(point, _)| point.output != name);
    }

    /// Hands the key presses and clicks queued since the last turn to the owner, in order, then marks
    /// the windows for a repaint. A `Close` stops the loop after this turn; keys after it are dropped.
    pub(crate) fn deliver_input(&mut self) {
        let keys = std::mem::take(&mut self.pending_keys);
        let clicks = std::mem::take(&mut self.pending_clicks);
        let releases = std::mem::take(&mut self.pending_releases);
        let scrolls = std::mem::take(&mut self.pending_scrolls);
        let mut delivered = false;
        if let Some(on_key) = self.on_key.as_mut()
            && !keys.is_empty()
        {
            delivered = true;
            for key in keys {
                if on_key(key) == KeyFlow::Close {
                    self.exit = true;
                    break;
                }
            }
        }
        if let Some(on_click) = self.on_click.as_mut()
            && !clicks.is_empty()
        {
            delivered = true;
            for click in clicks {
                if on_click(click) == KeyFlow::Close {
                    self.exit = true;
                    break;
                }
            }
        }
        // Releases follow the presses they end, so a press and its release in one turn stay in order.
        if let Some(on_release) = self.on_release.as_mut()
            && releases > 0
        {
            delivered = true;
            for _ in 0..releases {
                on_release();
            }
        }
        if let Some(on_scroll) = self.on_scroll.as_mut()
            && !scrolls.is_empty()
        {
            delivered = true;
            for (point, delta) in scrolls {
                on_scroll(point, delta);
            }
        }
        if delivered {
            for window in &mut self.windows {
                window.dirty = true;
            }
        }
    }

    /// How long the loop may block before the held key is due again.
    pub(crate) fn repeat_timeout(&self) -> Option<Duration> {
        self.held
            .as_ref()
            .map(|(_, _, due)| due.saturating_duration_since(Instant::now()))
    }

    /// Calls `on_timer` once per turn, after the turn's input, and keeps the time it asked for.
    /// A changed state repaints every window in this turn.
    pub(crate) fn tick_timer(&mut self, now: Instant) {
        let Some(on_timer) = self.on_timer.as_mut() else {
            return;
        };
        let Tick { next, changed } = on_timer(now);
        self.timer_next = next;
        if changed {
            for window in &mut self.windows {
                window.dirty = true;
            }
        }
    }

    /// How long the loop may block: until the held key or the timer is due, whichever is first.
    pub(crate) fn wait_timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        let timer = self
            .timer_next
            .map(|due| due.saturating_duration_since(now));
        match (self.repeat_timeout(), timer) {
            (Some(repeat), Some(timer)) => Some(repeat.min(timer)),
            (repeat, timer) => repeat.or(timer),
        }
    }

    /// Queues the held key once it is due. A rate of zero means repeat is disabled.
    pub(crate) fn fire_repeat(&mut self) {
        let now = Instant::now();
        if let Some((_, key, due)) = self.held.as_mut()
            && now >= *due
            && self.repeat.0 > 0
        {
            self.pending_keys.push(*key);
            *due = now + Duration::from_secs(1) / self.repeat.0.unsigned_abs();
        }
    }

    /// Paints and attaches a frame for every window that is configured and dirty.
    pub(crate) fn repaint(&mut self, qh: &QueueHandle<Self>) -> Result<(), WindowError> {
        for window in &mut self.windows {
            window.repaint(qh, &mut *self.paint)?;
        }
        Ok(())
    }

    /// Whether `id` is the touch point acting as the left button.
    fn holds_touch(&self, id: i32) -> bool {
        self.touch_point
            .as_ref()
            .is_some_and(|(held, _)| *held == id)
    }

    /// Whether the held touch point is still on a window this client owns. A point whose surface is
    /// gone gets no Up, so it must not keep the next finger from pressing.
    fn touch_is_live(&self) -> bool {
        self.touch_point.as_ref().is_some_and(|(_, surface)| {
            self.windows
                .iter()
                .any(|window| window.surface.id() == *surface)
        })
    }

    /// Releases the touch device the seat withdrew. The compositor cancels points still down when the
    /// device goes, so no release is queued; the held point is forgotten here.
    fn release_touch(&mut self) {
        self.touch_point = None;
        if let Some(touch) = self.touch.take()
            && touch.version() >= 3
        {
            touch.release();
        }
    }

    /// Releases the keyboard the seat withdrew. Keys queued for it are dropped with it.
    fn release_keyboard(&mut self) {
        self.pending_keys.clear();
        self.held = None;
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
        self.hover = None;
        self.hand_cursor = false;
        self.scroll = PointerScroll::default();
    }

    /// Ends a pointer frame: turns the scroll it collected into one delta at the pointer's position,
    /// queued for `on_scroll` when the owner takes scrolls.
    fn finish_pointer_frame(&mut self) {
        let scroll = std::mem::take(&mut self.scroll);
        if self.on_scroll.is_none() {
            return;
        }
        let dx = axis_to_delta(scroll.horizontal);
        let dy = axis_to_delta(scroll.vertical);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        if let Some(point) = self.hover_point() {
            self.pending_scrolls.push((point, ScrollDelta { dx, dy }));
        }
    }

    /// The scroll slot for one axis of the pointer frame.
    fn axis_scroll(&mut self, axis: Axis) -> Option<&mut AxisScroll> {
        match axis {
            Axis::VerticalScroll => Some(&mut self.scroll.vertical),
            Axis::HorizontalScroll => Some(&mut self.scroll.horizontal),
            _ => None,
        }
    }

    /// The pointer's position over its window in device pixels, or `None` off every window.
    fn hover_point(&self) -> Option<PointerPoint> {
        let hover = self.hover?;
        self.windows
            .iter()
            .find(|window| window.key == hover.key)
            .map(|window| window.point(hover))
    }

    /// Shows the hand cursor over a clickable spot and the arrow elsewhere. A request is sent only
    /// when the shape changes.
    fn update_cursor(&mut self) {
        let point = self.hover_point();
        let hand = match (point, self.is_clickable.as_mut()) {
            (Some(point), Some(is_clickable)) => is_clickable(point),
            _ => false,
        };
        if hand == self.hand_cursor {
            return;
        }
        let Some(shape) = self.pointer_shape.as_ref() else {
            return;
        };
        self.hand_cursor = hand;
        let shape_name = if hand { Shape::Pointer } else { Shape::Default };
        shape.set_shape(self.enter_serial, shape_name);
    }
}

impl Window {
    /// Creates the toplevel for one output (or none, when the compositor places it) and commits so
    /// the compositor answers with its first configure.
    fn new(
        globals: &Globals,
        qh: &QueueHandle<Client>,
        spec: &WindowSpec,
        key: OutputId,
        output: Option<&WlOutput>,
        fullscreen: bool,
    ) -> Self {
        // The surface carries its key, so `preferred_buffer_scale` finds this window.
        let surface = globals.compositor.create_surface(qh, key);
        let xdg = globals.wm_base.get_xdg_surface(&surface, qh, key);
        let toplevel = xdg.get_toplevel(qh, key);
        toplevel.set_title(spec.title.clone());
        toplevel.set_app_id(spec.app_id.clone());
        if fullscreen {
            // Before the first commit, so the compositor sizes the first configure to the output named.
            // Without one, the compositor picks the output the window sits on.
            toplevel.set_fullscreen(output);
        }
        let decoration = globals.decoration_manager.as_ref().map(|manager| {
            let decoration = manager.get_toplevel_decoration(&toplevel, qh, ());
            decoration.set_mode(DecorationMode::ServerSide);
            decoration
        });
        // A viewport is only useful with a fractional scale to render at, so both or neither.
        let (fractional, viewport) = match (
            globals.fractional_manager.as_ref(),
            globals.viewporter.as_ref(),
        ) {
            (Some(manager), Some(viewporter)) => (
                Some(manager.get_fractional_scale(&surface, qh, key)),
                Some(viewporter.get_viewport(&surface, qh, ())),
            ),
            _ => (None, None),
        };
        // The first commit carries no buffer. It asks the compositor for the initial configure.
        surface.commit();

        Self {
            key,
            surface,
            shm: globals.shm.clone(),
            xdg,
            toplevel,
            decoration,
            fractional,
            viewport,
            width: spec.width,
            height: spec.height,
            scale_120: SCALE_ONE,
            integer_scale: 1,
            scale_from_surface: false,
            configured: false,
            dirty: true,
            buffers: BufferCache::default(),
        }
    }

    /// The buffer size and the scale to paint at. With a viewport the buffer holds device pixels at
    /// the fractional scale and the viewport maps it back. Without one, the buffer holds the logical
    /// size times the integer buffer scale, and `set_buffer_scale` maps it back.
    fn physical(&self) -> (u32, u32, f32) {
        match self.viewport {
            Some(_) => (
                scaled(self.width, self.scale_120),
                scaled(self.height, self.scale_120),
                self.scale_120 as f32 / SCALE_ONE as f32,
            ),
            None => {
                let scale = self.integer_scale.max(1) as u32;
                (
                    self.width.saturating_mul(scale),
                    self.height.saturating_mul(scale),
                    scale as f32,
                )
            }
        }
    }

    /// Applies an integer buffer scale on the fallback path (no viewport). Takes effect with the next
    /// commit, which the repaint this asks for makes. Ignored with a viewport, which maps device
    /// pixels itself, and when the scale is unchanged or not positive.
    fn set_integer_scale(&mut self, scale: i32) {
        if self.viewport.is_some() || scale < 1 || scale == self.integer_scale {
            return;
        }
        self.integer_scale = scale;
        self.surface.set_buffer_scale(scale);
        self.dirty = true;
    }

    /// A pointer position over this window in device pixels, on the grid the frame is painted on.
    fn point(&self, hover: Hover) -> PointerPoint {
        let (width, height, scale) = self.physical();
        PointerPoint {
            output: self.key,
            x: hover.x * f64::from(scale),
            y: hover.y * f64::from(scale),
            width,
            height,
        }
    }

    /// Paints and attaches one frame when the window is configured and dirty. A frame that finds
    /// every buffer busy stays dirty, and the next buffer release comes back here.
    fn repaint(
        &mut self,
        qh: &QueueHandle<Client>,
        paint: &mut dyn FnMut(OutputId, u32, u32, f32) -> Result<Frame, String>,
    ) -> Result<(), WindowError> {
        if !self.configured || !self.dirty || !paintable(self.width, self.height) {
            return Ok(());
        }
        let (width, height, scale) = self.physical();
        let Some(slot) = self.buffers.acquire(&self.shm, qh, width, height)? else {
            return Ok(());
        };
        let frame = match paint(self.key, width, height, scale) {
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

    /// Destroys the surface and its role objects, children first. The buffers go with the cache.
    fn destroy(self) {
        if let Some(decoration) = &self.decoration {
            decoration.destroy();
        }
        self.toplevel.destroy();
        self.xdg.destroy();
        if let Some(fractional) = &self.fractional {
            fractional.destroy();
        }
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.surface.destroy();
    }
}

/// The pixels one axis moved in a pointer frame. Detents win over the smooth distance: a wheel sends
/// both for the same motion, and counting both would scroll twice.
#[must_use]
fn axis_to_delta(axis: AxisScroll) -> f32 {
    let notches = match (axis.value120, axis.discrete) {
        (Some(value120), _) => f64::from(value120) / VALUE120_PER_NOTCH,
        (None, Some(discrete)) => f64::from(discrete),
        (None, None) => return axis.pixels as f32,
    };
    (notches * WHEEL_SCROLL_STEP) as f32
}

/// A logical length in device pixels at `scale_120`, rounded to nearest.
fn scaled(logical: u32, scale_120: u32) -> u32 {
    ((u64::from(logical) * u64::from(scale_120) + u64::from(SCALE_ONE / 2)) / u64::from(SCALE_ONE))
        as u32
}

impl Dispatch<WlRegistry, GlobalListContents> for Client {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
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
            } if state.per_output && interface == WlOutput::interface().name => {
                state.add_output(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => state.remove_output(name),
            _ => {}
        }
    }
}

delegate_noop!(Client: WlCompositor);
delegate_noop!(Client: WlShmPool);
delegate_noop!(Client: ignore WlShm);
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
            // Each window's cache knows its own buffers; the first one that owns this buffer frees it.
            for window in &mut state.windows {
                if window.buffers.release(buffer) {
                    break;
                }
            }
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

impl Dispatch<XdgSurface, OutputId> for Client {
    fn event(
        state: &mut Self,
        xdg: &XdgSurface,
        event: xdg_surface::Event,
        key: &OutputId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event
            && let Some(window) = state.windows.iter_mut().find(|window| window.key == *key)
        {
            xdg.set_window_geometry(0, 0, window.width as i32, window.height as i32);
            xdg.ack_configure(serial);
            window.configured = true;
            window.dirty = true;
        }
    }
}

impl Dispatch<XdgToplevel, OutputId> for Client {
    fn event(
        state: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        key: &OutputId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            // A zero size means the compositor leaves the choice to the client: keep the spec's.
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if width > 0
                    && height > 0
                    && let Some(window) = state.windows.iter_mut().find(|window| window.key == *key)
                {
                    window.width = width as u32;
                    window.height = height as u32;
                }
            }
            xdg_toplevel::Event::Close => state.exit = true,
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, OutputId> for Client {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        output: &OutputId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_output::Event::Scale { factor } = event else {
            return;
        };
        // Only the window on this output follows its scale, and only when the surface has no
        // preferred scale of its own.
        if let Some(window) = state
            .windows
            .iter_mut()
            .find(|window| window.key == *output && !window.scale_from_surface)
        {
            window.set_integer_scale(factor);
        }
    }
}

impl Dispatch<WlSurface, OutputId> for Client {
    fn event(
        state: &mut Self,
        _: &WlSurface,
        event: wl_surface::Event,
        key: &OutputId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // `preferred_buffer_scale` (surface version 6) is the compositor's integer scale for this surface.
        let wl_surface::Event::PreferredBufferScale { factor } = event else {
            return;
        };
        if let Some(window) = state.windows.iter_mut().find(|window| window.key == *key) {
            window.scale_from_surface = true;
            window.set_integer_scale(factor);
        }
    }
}

impl Dispatch<WpFractionalScaleV1, OutputId> for Client {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        key: &OutputId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        if scale == 0 {
            return;
        }
        let Some(window) = state.windows.iter_mut().find(|window| window.key == *key) else {
            return;
        };
        if scale != window.scale_120 {
            window.scale_120 = scale;
            window.dirty = true;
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
                .globals
                .cursor_manager
                .as_ref()
                .map(|manager| manager.get_pointer(&pointer, qh, ()));
            state.pointer = Some(pointer);
        }
        // Touch follows the pointer's rule: acquired when advertised, released when withdrawn.
        if !capabilities.contains(Capability::Touch) {
            state.release_touch();
        } else if state.touch.is_none() {
            state.touch = Some(seat.get_touch(qh, ()));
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
        let mut pressed = None;
        match &event {
            wl_keyboard::Event::RepeatInfo { rate, delay } => state.repeat = (*rate, *delay),
            wl_keyboard::Event::Leave { .. } => state.held = None,
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => pressed = Some(*key),
            wl_keyboard::Event::Key { key, .. }
                if state.held.is_some_and(|(code, ..)| code == *key) =>
            {
                state.held = None;
            }
            _ => {}
        }
        let pending = &mut state.pending_keys;
        let held = &mut state.held;
        let (rate, delay) = state.repeat;
        state.keyboard.handle(event, |key| {
            pending.push(key);
            // A held key repeats, except Enter and Escape, which must act once.
            if let Some(code) = pressed {
                *held = (rate > 0 && repeats(key)).then(|| {
                    let wait = Duration::from_millis(u64::from(delay.unsigned_abs()));
                    (code, key, Instant::now() + wait)
                });
            }
        });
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
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                // Entering resets the cursor to the arrow, which the enter serial must answer;
                // `update_cursor` then shows the hand if the spot under the pointer is clickable.
                state.enter_serial = serial;
                state.hand_cursor = false;
                if let Some(shape) = &state.pointer_shape {
                    shape.set_shape(serial, Shape::Default);
                }
                state.hover = state
                    .windows
                    .iter()
                    .find(|window| window.surface.id() == surface.id())
                    .map(|window| Hover {
                        key: window.key,
                        x: surface_x,
                        y: surface_y,
                    });
                state.update_cursor();
            }
            wl_pointer::Event::Leave { .. } => {
                state.hover = None;
                state.hand_cursor = false;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(hover) = state.hover.as_mut() {
                    hover.x = surface_x;
                    hover.y = surface_y;
                }
                state.update_cursor();
            }
            wl_pointer::Event::Button {
                button,
                state: button_state,
                ..
            } => {
                if button == BTN_LEFT
                    && matches!(button_state, WEnum::Value(ButtonState::Pressed))
                    && state.on_click.is_some()
                    && let Some(point) = state.hover_point()
                {
                    state.pending_clicks.push(point);
                }
                if button == BTN_LEFT && matches!(button_state, WEnum::Value(ButtonState::Released))
                {
                    state.pending_releases += 1;
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => {
                if let Some(slot) = state.axis_scroll(axis) {
                    slot.pixels += value;
                }
            }
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => {
                if let Some(slot) = state.axis_scroll(axis) {
                    slot.value120 = Some(slot.value120.unwrap_or(0).saturating_add(value120));
                }
            }
            wl_pointer::Event::AxisDiscrete {
                axis: WEnum::Value(axis),
                discrete,
            } => {
                if let Some(slot) = state.axis_scroll(axis) {
                    slot.discrete = Some(slot.discrete.unwrap_or(0).saturating_add(discrete));
                }
            }
            wl_pointer::Event::Frame => state.finish_pointer_frame(),
            _ => {}
        }
    }
}

impl Dispatch<WlTouch, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlTouch,
        event: wl_touch::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The first touch point acts as the left button: a down is a press at its position, an up or
        // a cancel is the release. Other points are ignored, so a second finger neither clicks nor
        // moves the hover.
        match event {
            wl_touch::Event::Down {
                surface, id, x, y, ..
            } => {
                // A second finger neither clicks nor moves the hover. A held point with this same id
                // cannot be another finger, so its Up was lost and this down replaces it.
                if !state.holds_touch(id) && state.touch_is_live() {
                    return;
                }
                state.touch_point = Some((id, surface.id()));
                state.hover = state
                    .windows
                    .iter()
                    .find(|window| window.surface.id() == surface.id())
                    .map(|window| Hover {
                        key: window.key,
                        x,
                        y,
                    });
                if state.on_click.is_some()
                    && let Some(point) = state.hover_point()
                {
                    state.pending_clicks.push(point);
                }
            }
            wl_touch::Event::Motion { id, x, y, .. } if state.holds_touch(id) => {
                if let Some(hover) = state.hover.as_mut() {
                    hover.x = x;
                    hover.y = y;
                }
            }
            wl_touch::Event::Up { id, .. } if state.holds_touch(id) => {
                state.touch_point = None;
                state.pending_releases += 1;
            }
            wl_touch::Event::Cancel => {
                if state.touch_point.take().is_some() {
                    state.pending_releases += 1;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wheel(value120: i32) -> AxisScroll {
        AxisScroll {
            value120: Some(value120),
            ..AxisScroll::default()
        }
    }

    #[test]
    fn one_wheel_notch_scrolls_one_step() {
        assert_eq!(axis_to_delta(wheel(120)), 72.0);
    }

    #[test]
    fn a_one_and_a_half_notch_scroll_is_108_pixels() {
        assert_eq!(axis_to_delta(wheel(180)), 108.0);
    }

    #[test]
    fn a_negative_detent_scrolls_the_other_way() {
        assert_eq!(axis_to_delta(wheel(-120)), -72.0);
    }

    #[test]
    fn a_wheel_is_counted_once_even_with_its_smooth_distance() {
        let both = AxisScroll {
            pixels: 10.0,
            ..wheel(120)
        };
        assert_eq!(axis_to_delta(both), 72.0);
    }

    #[test]
    fn a_smooth_scroll_without_detents_is_its_distance() {
        let smooth = AxisScroll {
            pixels: 13.5,
            ..AxisScroll::default()
        };
        assert_eq!(axis_to_delta(smooth), 13.5);
    }

    #[test]
    fn older_discrete_steps_count_when_no_value120_came() {
        let discrete = AxisScroll {
            discrete: Some(2),
            ..AxisScroll::default()
        };
        assert_eq!(axis_to_delta(discrete), 144.0);
    }
}
