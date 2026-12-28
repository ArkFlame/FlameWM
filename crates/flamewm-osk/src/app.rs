//! The Wayland side of the keyboard: a bottom layer surface that never takes keyboard focus, pointer
//! and touch input on it, and the calloop loop that also serves the control socket.
//!
//! Hiding the keyboard destroys its layer surface and showing it creates a new one, so the surface is
//! mapped exactly while the keyboard is visible. `Osk` is the single source of that visibility.

use std::fs::File;
use std::ops::RangeInclusive;
use std::os::unix::net::UnixListener;
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction};
use flamewm_lock::osk::{Action, Effect, Osk, Rect, Repeat};
use flamewm_ui_wayland::shm::{BufferCache, paintable};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
    wl_touch,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};

use crate::control::{Command, Connections, POLL_INTERVAL, SocketFile};
use crate::inject::Injector;
use crate::stroke::{self, KEY_BACKSPACE, KEY_ENTER, KEY_LEFTSHIFT};
use flamewm_lock::osk_paint as paint;

/// Height of the keyboard panel in logical pixels: four key rows with their gaps and margins.
const PANEL_HEIGHT: u32 = 260;
/// `BTN_LEFT` from linux/input-event-codes.h: the button that presses a key with a mouse.
const BTN_LEFT: u32 = 0x110;
/// How long a frame that failed to paint or attach waits before the next attempt.
const FRAME_RETRY: Duration = Duration::from_millis(50);

struct App {
    qh: QueueHandle<App>,
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    layer_shell: ZwlrLayerShellV1,
    injector: Injector,
    /// Present exactly while the keyboard is mapped.
    surface: Option<wl_surface::WlSurface>,
    layer: Option<ZwlrLayerSurfaceV1>,
    /// The compositor has sent the configure for the current layer surface.
    configured: bool,
    width: u32,
    osk: Osk,
    repeat: Repeat,
    /// The key under the pointer or finger; it is drawn highlighted.
    held: Option<Action>,
    pointer: Option<wl_pointer::WlPointer>,
    pointer_at: (f64, f64),
    touch: Option<wl_touch::WlTouch>,
    /// The touch point that is pressing a key. Other points are ignored.
    touch_id: Option<i32>,
    cache: BufferCache,
    dirty: bool,
    exit: bool,
    failure: Option<String>,
    /// Control-socket clients that have not finished sending their command.
    control: Connections,
}

impl App {
    fn panel(&self) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: f64::from(self.width),
            h: f64::from(PANEL_HEIGHT),
        }
    }

    /// Applies a control command, then maps or unmaps the surface to match.
    fn command(&mut self, command: Command) {
        match command {
            Command::Toggle => self.osk.toggle(),
            Command::Show => {
                if !self.osk.is_visible() {
                    self.osk.toggle();
                }
            }
            Command::Hide => self.osk.hide(),
            Command::Quit => {
                self.exit = true;
                return;
            }
        }
        self.sync();
    }

    /// Maps the layer surface while the keyboard is visible and unmaps it while it is hidden.
    fn sync(&mut self) {
        match (self.osk.is_visible(), self.layer.is_some()) {
            (true, false) => self.map(),
            (false, true) => self.unmap(),
            _ => {}
        }
        self.dirty = true;
    }

    /// Creates the surface and the bottom layer. The empty commit makes the compositor configure it;
    /// the first buffer is attached after that configure.
    fn map(&mut self) {
        let surface = self.compositor.create_surface(&self.qh, ());
        let layer = self.layer_shell.get_layer_surface(
            &surface,
            None,
            zwlr_layer_shell_v1::Layer::Top,
            "flamewm-osk".into(),
            &self.qh,
            (),
        );
        layer.set_anchor(
            zwlr_layer_surface_v1::Anchor::Bottom
                | zwlr_layer_surface_v1::Anchor::Left
                | zwlr_layer_surface_v1::Anchor::Right,
        );
        layer.set_size(0, PANEL_HEIGHT);
        // Reserve the panel's height so maximised windows do not extend under the keyboard.
        layer.set_exclusive_zone(PANEL_HEIGHT as i32);
        // None: the panel never takes keyboard focus, so the focused window keeps the keys.
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        surface.commit();
        self.surface = Some(surface);
        self.layer = Some(layer);
        self.configured = false;
    }

    /// Destroys the layer and its surface, which unmaps the panel, and drops any input in progress.
    fn unmap(&mut self) {
        if let Some(layer) = self.layer.take() {
            layer.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.configured = false;
        self.held = None;
        self.touch_id = None;
        self.repeat.stop();
    }

    /// A press on a key: types it, and starts the repeat for Backspace.
    fn press_at(&mut self, x: f64, y: f64) {
        if !self.osk.is_visible() {
            return;
        }
        let Some(action) = self.osk.hit(self.panel(), x, y) else {
            return;
        };
        self.held = Some(action);
        let effect = self.osk.press(action);
        self.apply(effect);
        if Repeat::repeats(action) {
            self.repeat.start(Instant::now());
        }
        self.sync();
    }

    fn release(&mut self) {
        self.held = None;
        self.repeat.stop();
        self.dirty = true;
    }

    /// Drops the pointer the seat withdrew, so a later Pointer capability gets a fresh one.
    fn drop_pointer(&mut self) {
        let Some(pointer) = self.pointer.take() else {
            return;
        };
        // `wl_pointer.release` exists from version 3; an older pointer is simply dropped.
        if pointer.version() >= 3 {
            pointer.release();
        }
        self.pointer_at = (0.0, 0.0);
        self.release();
    }

    /// Drops the touch device the seat withdrew, so a later Touch capability gets a fresh one.
    fn drop_touch(&mut self) {
        let Some(touch) = self.touch.take() else {
            return;
        };
        // `wl_touch.release` exists from version 3; an older touch is simply dropped.
        if touch.version() >= 3 {
            touch.release();
        }
        self.touch_id = None;
        self.release();
    }

    fn apply(&self, effect: Effect) {
        match effect {
            Effect::None => {}
            Effect::Char(c) => {
                if let Some(stroke) = stroke::for_char(c) {
                    self.tap(stroke.key, stroke.shift);
                }
            }
            Effect::Backspace => self.tap(KEY_BACKSPACE, false),
            Effect::Enter => self.tap(KEY_ENTER, false),
        }
    }

    /// One press and release of `key`, with Shift held around it when `shift` is set.
    fn tap(&self, key: u32, shift: bool) {
        if shift {
            self.injector.key(KEY_LEFTSHIFT, true);
        }
        self.injector.key(key, true);
        self.injector.key(key, false);
        if shift {
            self.injector.key(KEY_LEFTSHIFT, false);
        }
    }

    fn fire_repeat(&mut self, now: Instant) {
        for _ in 0..self.repeat.due(now) {
            self.tap(KEY_BACKSPACE, false);
        }
    }

    fn repeat_timeout(&self) -> Option<Duration> {
        self.repeat
            .next_at()
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// Paints and attaches a frame if the panel is dirty and configured. A busy buffer pool defers
    /// the frame; the release of a buffer then repaints it.
    fn repaint(&mut self) -> Result<(), String> {
        if !self.dirty || !self.configured || !paintable(self.width, PANEL_HEIGHT) {
            return Ok(());
        }
        let Some(surface) = self.surface.clone() else {
            return Ok(());
        };
        let Some(slot) = self
            .cache
            .acquire(&self.shm, &self.qh, self.width, PANEL_HEIGHT)
            .map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        self.cache.deferred = false;
        let keys = if self.osk.is_visible() {
            self.osk.keys(self.panel())
        } else {
            Vec::new()
        };
        let pixels = match paint::render(
            &keys,
            self.held,
            self.osk.shifted(),
            self.width,
            PANEL_HEIGHT,
        ) {
            Ok(pixels) => pixels,
            Err(error) => {
                self.cache.release_acquired(&slot);
                return Err(format!("paint: {error}"));
            }
        };
        if let Err(error) = self.cache.write(&slot, &pixels) {
            self.cache.release_acquired(&slot);
            return Err(format!("frame write: {error}"));
        }
        surface.attach(Some(&slot.buffer), 0, 0);
        surface.damage(0, 0, self.width as i32, PANEL_HEIGHT as i32);
        surface.commit();
        self.dirty = false;
        Ok(())
    }
}

fn bind<I>(
    globals: &GlobalList,
    qh: &QueueHandle<App>,
    name: &str,
    versions: RangeInclusive<u32>,
) -> Result<I, String>
where
    I: Proxy + 'static,
    App: Dispatch<I, ()>,
{
    globals
        .bind(qh, versions, ())
        .map_err(|error| format!("{name} is not available: {error}"))
}

/// Runs the keyboard until it is told to quit or the display goes away. `lock` is the instance claim
/// and stays open for the whole run; `listener` receives the control commands. `socket` removes the
/// socket file on every exit, and is dropped before the claim.
pub fn run(lock: File, listener: UnixListener, socket: SocketFile) -> Result<(), String> {
    let _claim = lock;
    let _socket = socket;
    let connection = Connection::connect_to_env()
        .map_err(|error| format!("cannot reach the Wayland display: {error}"))?;
    let (globals, mut queue) = registry_queue_init::<App>(&connection)
        .map_err(|error| format!("Wayland registry: {error}"))?;
    let qh = queue.handle();

    let compositor: wl_compositor::WlCompositor = bind(&globals, &qh, "wl_compositor", 1..=4)?;
    let shm: wl_shm::WlShm = bind(&globals, &qh, "wl_shm", 1..=1)?;
    let layer_shell: ZwlrLayerShellV1 = bind(&globals, &qh, "zwlr_layer_shell_v1", 1..=4)?;
    let seat: wl_seat::WlSeat = bind(&globals, &qh, "wl_seat", 1..=9)?;
    let manager: ZwpVirtualKeyboardManagerV1 =
        bind(&globals, &qh, "zwp_virtual_keyboard_manager_v1", 1..=1)?;
    let injector = Injector::new(&manager, &seat, &qh)?;

    let mut app = App {
        qh: qh.clone(),
        compositor,
        shm,
        layer_shell,
        injector,
        surface: None,
        layer: None,
        configured: false,
        width: 0,
        osk: Osk::new(),
        repeat: Repeat::default(),
        held: None,
        pointer: None,
        pointer_at: (0.0, 0.0),
        touch: None,
        touch_id: None,
        cache: BufferCache::default(),
        dirty: true,
        exit: false,
        failure: None,
        control: Connections::default(),
    };
    // The keyboard starts visible: a later launch is what hides it.
    app.osk.toggle();
    app.sync();
    queue
        .roundtrip(&mut app)
        .map_err(|error| format!("Wayland roundtrip: {error}"))?;

    let mut event_loop: EventLoop<App> =
        EventLoop::try_new().map_err(|error| format!("event loop: {error}"))?;
    let handle = event_loop.handle();
    // The source only reads the socket, which wakes the loop. Events are dispatched in the loop body.
    handle
        .insert_source(
            Generic::new(connection.clone(), Interest::READ, Mode::Level),
            |_, socket, app: &mut App| {
                if let Some(guard) = socket.prepare_read()
                    && let Err(error) = guard.read()
                    && app.failure.is_none()
                {
                    app.failure = Some(error.to_string());
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| format!("Wayland socket source: {}", error.error))?;
    handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, app: &mut App| {
                // Commands are read and applied by the loop, so this callback returns at once.
                app.control.accept(listener, Instant::now());
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| format!("control socket source: {}", error.error))?;

    // A frame that failed stays dirty and is retried on a short timer. Its message is logged once per
    // failing run, not on every retry.
    let mut frame_failing = false;
    loop {
        queue
            .dispatch_pending(&mut app)
            .map_err(|error| format!("Wayland dispatch: {error}"))?;
        if let Some(message) = app.failure.take() {
            return Err(message);
        }
        for command in app.control.drain(Instant::now()) {
            app.command(command);
        }
        match app.repaint() {
            Ok(()) => frame_failing = false,
            Err(error) => {
                if !frame_failing {
                    eprintln!("flamewm-osk: frame not drawn, retrying: {error}");
                }
                frame_failing = true;
            }
        }
        if app.exit {
            return Ok(());
        }
        connection
            .flush()
            .map_err(|error| format!("Wayland flush: {error}"))?;
        // Blocks until the socket or the control socket is ready, or until the nearest of a held key's
        // repeat, a failed frame's retry, or a control client's next look.
        let timeout = [
            frame_failing.then_some(FRAME_RETRY),
            app.repeat_timeout(),
            app.control.is_waiting().then_some(POLL_INTERVAL),
        ]
        .into_iter()
        .flatten()
        .min();
        event_loop
            .dispatch(timeout, &mut app)
            .map_err(|error| format!("event loop: {error}"))?;
        app.fire_repeat(Instant::now());
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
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

impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities { capabilities } = event else {
            return;
        };
        let WEnum::Value(capabilities) = capabilities else {
            return;
        };
        if capabilities.contains(wl_seat::Capability::Pointer) {
            if state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        } else {
            state.drop_pointer();
        }
        if capabilities.contains(wl_seat::Capability::Touch) {
            if state.touch.is_none() {
                state.touch = Some(seat.get_touch(qh, ()));
            }
        } else {
            state.drop_touch();
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => state.pointer_at = (surface_x, surface_y),
            wl_pointer::Event::Button {
                button,
                state: button_state,
                ..
            } if button == BTN_LEFT => match button_state {
                WEnum::Value(wl_pointer::ButtonState::Pressed) => {
                    let (x, y) = state.pointer_at;
                    state.press_at(x, y);
                }
                WEnum::Value(wl_pointer::ButtonState::Released) => state.release(),
                _ => {}
            },
            _ => {}
        }
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for App {
    fn event(
        state: &mut Self,
        _: &wl_touch::WlTouch,
        event: wl_touch::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_touch::Event::Down { id, x, y, .. } => {
                if state.touch_id.is_none() {
                    state.touch_id = Some(id);
                    state.press_at(x, y);
                }
            }
            wl_touch::Event::Up { id, .. } if state.touch_id == Some(id) => {
                state.touch_id = None;
                state.release();
            }
            wl_touch::Event::Cancel => {
                if state.touch_id.take().is_some() {
                    state.release();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for App {
    fn event(
        state: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            state.cache.release(buffer);
            if state.cache.deferred {
                state.dirty = true;
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Events from a surface that was already destroyed are ignored.
        if state.layer.as_ref() != Some(layer) {
            return;
        }
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, .. } => {
                layer.ack_configure(serial);
                state.width = width.max(1);
                state.configured = true;
                state.dirty = true;
            }
            // The compositor removed the layer (for example its output went away): hide the keyboard.
            zwlr_layer_surface_v1::Event::Closed => {
                state.osk.hide();
                state.unmap();
            }
            _ => {}
        }
    }
}

delegate_noop!(App: wl_compositor::WlCompositor);
delegate_noop!(App: wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ZwlrLayerShellV1);
delegate_noop!(App: ZwpVirtualKeyboardManagerV1);
delegate_noop!(App: ZwpVirtualKeyboardV1);
