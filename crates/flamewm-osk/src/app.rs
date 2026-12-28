//! The Wayland side of the keyboard: a bottom layer surface that never takes keyboard focus, pointer
//! and touch input on it, and the calloop loop that also serves the control socket.
//!
//! Hiding the keyboard destroys its layer surface and showing it creates a new one, so the surface is
//! mapped exactly while the keyboard is visible. `Osk` is the single source of that visibility.
//!
//! The panel is painted at device pixels. With `wp_fractional_scale_v1` and `wp_viewporter` the buffer
//! is the panel times the preferred fractional scale and the viewport maps it back; without them the
//! buffer is the panel times an integer scale, `preferred_buffer_scale` when the compositor sends it and
//! otherwise the largest scale of the outputs the panel is on. Pointer and touch positions stay in
//! logical pixels, which is what the layout uses.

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
    wl_buffer, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface, wl_touch,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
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
/// `wp_fractional_scale_v1` sends scales in 120ths: 120 is 1x, 180 is 1.5x.
const SCALE_ONE: u32 = 120;

/// A connected output: its registry name (the user data of its `wl_output`), the object, and the
/// integer scale its `scale` event last sent.
struct OutputScale {
    name: u32,
    object: wl_output::WlOutput,
    scale: i32,
}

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
    /// Logical width of the panel, from the configure.
    width: u32,
    /// Every output the registry advertises, with its scale.
    outputs: Vec<OutputScale>,
    /// Registry names of the outputs the layer surface is on, from its enter and leave events.
    entered: Vec<u32>,
    /// The surface's `preferred_buffer_scale` (surface version 6), when the compositor sends one.
    preferred_scale: Option<i32>,
    /// The fractional scale in 120ths, from `wp_fractional_scale_v1`, while the surface has one.
    scale_120: u32,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    /// Present with the layer surface when the compositor offers both fractional scale and a viewport.
    fractional: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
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
        // None: the compositor places the panel on the focused window's output (it asks for this
        // namespace), so the keys appear where the typing goes.
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        // Both globals or neither: a viewport is only useful to map a fractional-scale buffer.
        let (fractional, viewport) = match (&self.fractional_manager, &self.viewporter) {
            (Some(manager), Some(viewporter)) => (
                Some(manager.get_fractional_scale(&surface, &self.qh, ())),
                Some(viewporter.get_viewport(&surface, &self.qh, ())),
            ),
            _ => (None, None),
        };
        surface.commit();
        self.surface = Some(surface);
        self.layer = Some(layer);
        self.fractional = fractional;
        self.viewport = viewport;
        self.configured = false;
        self.entered.clear();
        self.preferred_scale = None;
        self.scale_120 = SCALE_ONE;
    }

    /// Destroys the layer and its surface, which unmaps the panel, and drops any input in progress.
    fn unmap(&mut self) {
        if let Some(layer) = self.layer.take() {
            layer.destroy();
        }
        // The scale objects name the surface, so they go first.
        if let Some(fractional) = self.fractional.take() {
            fractional.destroy();
        }
        if let Some(viewport) = self.viewport.take() {
            viewport.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.configured = false;
        self.held = None;
        self.touch_id = None;
        self.repeat.stop();
        self.entered.clear();
        self.preferred_scale = None;
    }

    /// The buffer's pixel size and the scale the painter draws at. With a viewport the buffer holds
    /// device pixels at the fractional scale and the viewport maps them back to the panel. Without one
    /// the buffer is the panel times the integer scale, which `set_buffer_scale` maps back.
    fn physical(&self) -> (u32, u32, f32) {
        if self.viewport.is_some() {
            return (
                scaled(self.width, self.scale_120),
                scaled(PANEL_HEIGHT, self.scale_120),
                self.scale_120 as f32 / SCALE_ONE as f32,
            );
        }
        let scale = self.integer_scale();
        (
            self.width.saturating_mul(scale),
            PANEL_HEIGHT.saturating_mul(scale),
            scale as f32,
        )
    }

    /// The integer buffer scale for a surface without a viewport: the compositor's preferred scale
    /// when it sent one, else the largest scale of the outputs the panel is on, else 1.
    fn integer_scale(&self) -> u32 {
        if let Some(scale) = self.preferred_scale {
            return scale.max(1) as u32;
        }
        self.entered
            .iter()
            .filter_map(|name| self.outputs.iter().find(|output| output.name == *name))
            .map(|output| output.scale.max(1) as u32)
            .max()
            .unwrap_or(1)
    }

    /// Binds an advertised output and starts it at scale 1 until its `scale` event. Version 4 adds
    /// names the panel does not use, so the object is what it needs. The object carries its registry
    /// name, which is how its events find this entry.
    fn add_output(
        &mut self,
        registry: &wl_registry::WlRegistry,
        name: u32,
        version: u32,
        qh: &QueueHandle<App>,
    ) {
        if self.outputs.iter().any(|known| known.name == name) {
            return;
        }
        let object: wl_output::WlOutput = registry.bind(name, version.clamp(1, 4), qh, name);
        self.outputs.push(OutputScale {
            name,
            object,
            scale: 1,
        });
    }

    /// Forgets a removed output, and the panel's place on it.
    fn remove_output(&mut self, name: u32) {
        let Some(index) = self.outputs.iter().position(|known| known.name == name) else {
            return;
        };
        let gone = self.outputs.swap_remove(index);
        // `wl_output.release` exists from version 3; an older object is simply dropped.
        if gone.object.version() >= 3 {
            gone.object.release();
        }
        self.entered.retain(|known| *known != name);
        self.dirty = true;
    }

    /// Records that the panel is on `output`, or has left it. Its scale follows from the outputs it is on.
    fn set_entered(&mut self, output: &wl_output::WlOutput, entered: bool) {
        let Some(name) = self
            .outputs
            .iter()
            .find(|known| known.object == *output)
            .map(|known| known.name)
        else {
            return;
        };
        self.entered.retain(|known| *known != name);
        if entered {
            self.entered.push(name);
        }
        self.dirty = true;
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
        let (width, height, scale) = self.physical();
        let Some(slot) = self
            .cache
            .acquire(&self.shm, &self.qh, width, height)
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
        let pixels = match paint::render(&keys, self.held, self.osk.shifted(), width, height, scale)
        {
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
        // A viewport maps device pixels itself; the buffer scale only applies without one.
        if self.viewport.is_none() {
            surface.set_buffer_scale(self.integer_scale() as i32);
        }
        surface.damage_buffer(0, 0, width as i32, height as i32);
        if let Some(viewport) = &self.viewport {
            viewport.set_destination(self.width as i32, PANEL_HEIGHT as i32);
        }
        surface.commit();
        self.dirty = false;
        Ok(())
    }
}

/// A logical length in device pixels at `scale_120`, rounded to nearest.
fn scaled(logical: u32, scale_120: u32) -> u32 {
    ((u64::from(logical) * u64::from(scale_120) + u64::from(SCALE_ONE / 2)) / u64::from(SCALE_ONE))
        as u32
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

    // Version 6 carries `preferred_buffer_scale`; the shared window binds the same range.
    let compositor: wl_compositor::WlCompositor = bind(&globals, &qh, "wl_compositor", 4..=6)?;
    let shm: wl_shm::WlShm = bind(&globals, &qh, "wl_shm", 1..=1)?;
    let layer_shell: ZwlrLayerShellV1 = bind(&globals, &qh, "zwlr_layer_shell_v1", 1..=4)?;
    let seat: wl_seat::WlSeat = bind(&globals, &qh, "wl_seat", 1..=9)?;
    let manager: ZwpVirtualKeyboardManagerV1 =
        bind(&globals, &qh, "zwp_virtual_keyboard_manager_v1", 1..=1)?;
    let injector = Injector::new(&manager, &seat, &qh)?;
    // Scale globals are optional: without them the panel is painted at the integer scale.
    let fractional_manager = globals.bind(&qh, 1..=1, ()).ok();
    let viewporter = globals.bind(&qh, 1..=1, ()).ok();
    // Outputs advertised before the connection started come from the registry snapshot; outputs
    // that appear later arrive as registry events.
    let advertised: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|global| global.interface == wl_output::WlOutput::interface().name)
            .map(|global| (global.name, global.version))
            .collect()
    });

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
        outputs: Vec::new(),
        entered: Vec::new(),
        preferred_scale: None,
        scale_120: SCALE_ONE,
        fractional_manager,
        viewporter,
        fractional: None,
        viewport: None,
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
    for (name, version) in advertised {
        app.add_output(globals.registry(), name, version, &qh);
    }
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
    let control_token = handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, app: &mut App| {
                // Commands are read and applied by the loop, so this callback returns at once.
                app.control.accept(listener, Instant::now());
                // Out of descriptors the backlog stays readable: unpolling the listener here stops
                // it waking the loop at once, and the loop re-enables it when the back-off ends.
                Ok(if app.control.is_paused() {
                    PostAction::Disable
                } else {
                    PostAction::Continue
                })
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
        if app.control.resume_due(Instant::now()) {
            handle
                .enable(&control_token)
                .map_err(|error| format!("control socket source: {error}"))?;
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
            app.control.pause_remaining(Instant::now()),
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
            } if interface == wl_output::WlOutput::interface().name => {
                state.add_output(registry, name, version, qh);
            }
            wl_registry::Event::GlobalRemove { name } => state.remove_output(name),
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for App {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_output::Event::Scale { factor } = event else {
            return;
        };
        let changed = match state.outputs.iter_mut().find(|known| known.name == *name) {
            Some(output) if factor >= 1 && output.scale != factor => {
                output.scale = factor;
                true
            }
            _ => false,
        };
        state.dirty |= changed;
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        state: &mut Self,
        surface: &wl_surface::WlSurface,
        event: wl_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Events from a surface that was already destroyed are ignored.
        if state.surface.as_ref() != Some(surface) {
            return;
        }
        match event {
            wl_surface::Event::Enter { output } => state.set_entered(&output, true),
            wl_surface::Event::Leave { output } => state.set_entered(&output, false),
            // Surface version 6: the compositor's integer scale for this surface. It wins over the outputs.
            wl_surface::Event::PreferredBufferScale { factor } => {
                if factor >= 1 && state.preferred_scale != Some(factor) {
                    state.preferred_scale = Some(factor);
                    state.dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for App {
    fn event(
        state: &mut Self,
        fractional: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The object of a surface that was already destroyed is ignored.
        if state.fractional.as_ref() != Some(fractional) {
            return;
        }
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        if scale != 0 && scale != state.scale_120 {
            state.scale_120 = scale;
            state.dirty = true;
        }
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
delegate_noop!(App: ZwlrLayerShellV1);
delegate_noop!(App: ZwpVirtualKeyboardManagerV1);
delegate_noop!(App: ZwpVirtualKeyboardV1);
delegate_noop!(App: WpFractionalScaleManagerV1);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);

#[cfg(test)]
mod tests {
    use super::scaled;

    #[test]
    fn logical_lengths_round_to_the_nearest_device_pixel() {
        assert_eq!(scaled(260, 120), 260);
        assert_eq!(scaled(260, 180), 390);
        assert_eq!(scaled(101, 150), 126);
        assert_eq!(scaled(1, 180), 2);
    }
}
