//! Wayland lock client: the protocol side of presenting the lock without X11.
//!
//! `present` turns the lock document into an RGBA8 frame; this module puts that frame on screen.
//! It drives `ext-session-lock-v1` as an ordinary client — connect, lock, and for each configured
//! lock surface attach a shared-memory buffer holding the painted frame. The frame is painted at
//! device pixels: `wp_fractional_scale_v1` gives each surface its scale and `wp_viewporter` maps the
//! buffer back onto the logical size the compositor configured.
//!
//! The compositor is the authority: it confirms the lock, decides each surface size, and shows
//! nothing else while the surfaces are up. This code never draws over another client.

use std::time::{Duration, Instant};
use wayland_client::WEnum;
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::{Event as BufferEvent, WlBuffer};
use wayland_client::protocol::wl_callback::{Event as CallbackEvent, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::{Event as RegistryEvent, WlRegistry};
use wayland_client::protocol::wl_seat::{Event as SeatEvent, WlSeat};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1;
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_surface_v1::{
    Event as LockSurfaceEvent, ExtSessionLockSurfaceV1,
};
use wayland_protocols::ext::session_lock::v1::client::ext_session_lock_v1::{
    Event as LockEvent, ExtSessionLockV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::{
    self, WpFractionalScaleManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::{self, WpViewport};
use wayland_protocols::wp::viewporter::client::wp_viewporter::{self, WpViewporter};

use crate::present::Frame;
use crate::seat::{CapabilityChange, advertises_keyboard, capability_change};
use crate::secret::{push_key, wipe_keys};
use flamewm_ui_wayland::shm::{BufferCache, ShmError, paintable};

use crate::document::{self, Hit};
use crate::osk::{Osk, Repeat};

/// `BTN_LEFT` from linux/input-event-codes.h: the only button the lock acts on.
const BTN_LEFT: u32 = 0x110;

/// `wp_fractional_scale_v1` sends scales in 120ths: 120 is 1x, 150 is 1.25x.
const SCALE_ONE: u32 = 120;

/// The largest scale a lock surface is painted at, in 120ths. A scale past this is no display's
/// scale, and its buffer would grow without bound; the scale already in use stays instead.
const MAX_SCALE_120: u32 = 4 * SCALE_ONE;

/// A logical length in device pixels at `scale_120`, rounded to nearest. A non-zero length keeps at
/// least one device pixel; an empty one stays empty.
fn device_length(logical: u32, scale_120: u32) -> u32 {
    if logical == 0 {
        return 0;
    }
    let device = (u64::from(logical) * u64::from(scale_120) + u64::from(SCALE_ONE / 2))
        / u64::from(SCALE_ONE);
    u32::try_from(device).unwrap_or(u32::MAX).max(1)
}

/// A logical coordinate converted to device pixels, given the device and logical lengths of the axis
/// it lies on. Pointer events use it so they land on the grid the frame was painted on.
fn device_point(logical: f64, device: u32, logical_length: u32) -> f64 {
    logical * f64::from(device) / f64::from(logical_length)
}

/// The scale objects of one lock surface, and the scale its frame is painted at.
struct SurfaceScale {
    /// The `wl_surface` these belong to. Scale events name the surface by this id.
    surface: ObjectId,
    /// `wp_fractional_scale_v1`: the compositor's preferred scale for the surface.
    fractional: Option<WpFractionalScaleV1>,
    /// `wp_viewport`: maps the device-pixel buffer onto the logical surface size.
    viewport: Option<WpViewport>,
    /// The scale the frame is painted at, in 120ths. It stays 1x without a viewport.
    scale_120: u32,
}

impl SurfaceScale {
    /// Destroys the scale objects. They go before their `wl_surface`, as the surface's role does.
    fn destroy(self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        if let Some(fractional) = &self.fractional {
            fractional.destroy();
        }
    }
}

/// A lock surface the compositor configured, and the logical size it asked for.
pub struct ConfiguredSurface {
    pub surface: WlSurface,
    pub lock_surface: ExtSessionLockSurfaceV1,
    /// The output this surface covers; removing that output retires the surface.
    pub output: WlOutput,
    /// Logical size, as configured. The frame is painted at the device size `device_size` gives.
    pub width: u32,
    pub height: u32,
}

/// What the client state needs from the application: pixels for a configured size, in device pixels.
pub type FrameFn = Box<dyn FnMut(&crate::view::LockView, u32, u32) -> Result<Frame, String>>;

/// Reason the lock could not be presented.
#[derive(Debug)]
pub enum LockError {
    /// No `WAYLAND_DISPLAY`, or the connection failed.
    Connect(String),
    /// The compositor does not offer `ext_session_lock_manager_v1`.
    NoGlobal,
    /// The compositor refused the lock and sent `finished`.
    Refused,
    /// A surface was configured but its frame could not be painted.
    Paint(String),
    /// The protocol exchange failed.
    Protocol(String),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connect(message) => write!(f, "connect to Wayland: {message}"),
            Self::NoGlobal => write!(f, "compositor does not offer ext_session_lock_manager_v1"),
            Self::Refused => write!(f, "compositor refused the session lock"),
            Self::Paint(message) => write!(f, "paint lock surface: {message}"),
            Self::Protocol(message) => write!(f, "session lock protocol: {message}"),
        }
    }
}

impl std::error::Error for LockError {}

impl From<ShmError> for LockError {
    fn from(error: ShmError) -> Self {
        match error {
            ShmError::Paint(message) => Self::Paint(message),
            ShmError::Protocol(message) => Self::Protocol(message),
        }
    }
}

/// Client-side state, owned by the event loop.
pub struct LockClient {
    frame: FrameFn,
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    pointer: Option<wayland_client::protocol::wl_pointer::WlPointer>,
    /// The seat's touch device, acquired when advertised like the pointer.
    touch: Option<wayland_client::protocol::wl_touch::WlTouch>,
    /// Where the pointer is over a lock surface: the surface and its position in logical pixels.
    /// `press_at` converts them to device pixels, the grid the frame is painted on.
    pointer_at: Option<(ObjectId, f64, f64)>,
    /// The on-screen keyboard: hidden until its button is pressed.
    pub(crate) keyboard: Osk,
    /// The held on-screen Backspace, which repeats until its release.
    repeat: Repeat,
    pub lock: Option<ExtSessionLockV1>,
    /// Lock surfaces created but not yet configured.
    pending: Vec<(WlSurface, ExtSessionLockSurfaceV1, WlOutput)>,
    /// Outputs this lock bound, by registry name, so `global_remove` can find the one that left.
    outputs: Vec<(u32, WlOutput)>,
    /// Surfaces the compositor configured.
    pub configured: Vec<ConfiguredSurface>,
    /// Set once the compositor reports `locked`; nothing else may be drawn from then on.
    pub locked: bool,
    /// Set when the compositor refused or ended the lock.
    pub finished: bool,
    /// Bounded shm arenas; each slot is reused only after the compositor releases it.
    buffers: BufferCache,
    /// The lock state machine: password buffer, status, backoff.
    pub(crate) state: crate::state::LockState,
    /// Password decoding for keys the seat sends.
    pub(crate) input: crate::seat::SeatInput,
    /// Where a PAM outcome arrives from the worker thread.
    /// Verdicts tagged with the attempt id they answer; see `LockState::attempt_is_current`.
    pub(crate) outcomes: Option<std::sync::mpsc::Receiver<(u64, crate::pam::Outcome)>>,
    /// Read end of the completion wake: the PAM worker writes one byte after it sends its
    /// verdict (or drops its end if it dies), so the loop sleeps on the fd instead of polling.
    pub(crate) outcome_wake: Option<std::os::unix::net::UnixStream>,
    /// Verdicts of cancelled attempts that have not arrived yet. They are not polled for wake-up:
    /// `poll_outcome` drains them once per loop turn, so a late wrong guess still charges the backoff.
    pub(crate) abandoned_outcomes: Vec<std::sync::mpsc::Receiver<(u64, crate::pam::Outcome)>>,
    /// User being authenticated.
    pub(crate) username: String,
    /// Hour and minute the clock was last painted with, so the next minute repaints it.
    pub(crate) shown_minute: Option<(u8, u8)>,
    /// Settings the lock paints with.
    pub(crate) settings: crate::settings::LockSettings,
    /// How a submitted password is checked.
    pub(crate) authenticate: std::sync::Arc<Authenticator>,
    /// Bounds the PAM workers that may run at once; see `crate::pam::WorkerSlots`.
    pub(crate) worker_slots: std::sync::Arc<crate::pam::WorkerSlots>,
    /// Current projection of the lock state; refreshed before each paint.
    pub(crate) view: crate::view::LockView,
    /// Set when authentication succeeded; the loop unlocks and exits.
    pub(crate) unlock: bool,
    /// A key changed what should be on screen.
    ///
    /// Painting a full lock document is expensive; painting once per loop turn instead of once
    /// per key keeps the event queue from being starved while a password is typed.
    pub(crate) dirty: bool,
    /// The lock owns the saver clock; the compositor still owns the secure surfaces.
    last_activity: Instant,
    /// Saver cadence floor: the earliest time the next saver frame may be drawn. A frame is drawn
    /// only once this has passed and a lock surface has no frame callback outstanding.
    saver_next_frame: Option<Instant>,
    /// Frame callbacks the saver waits on, as `(surface, callback)`: one per lock surface that
    /// committed a saver frame and has not had `done` yet. Cleared when the saver ends.
    saver_callbacks: Vec<(ObjectId, WlCallback)>,
    saver_frames: std::collections::BTreeMap<(u32, u32), crate::ribbons::RibbonFrames>,
    /// The fractional-scale manager and the viewporter, when the compositor offers them.
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    /// The scale objects of every lock surface this lock created.
    scales: Vec<SurfaceScale>,
}

impl LockClient {
    pub fn new(frame: FrameFn) -> Self {
        Self {
            frame,
            compositor: None,
            shm: None,
            pointer: None,
            touch: None,
            pointer_at: None,
            keyboard: Osk::new(),
            repeat: Repeat::default(),
            lock: None,
            pending: Vec::new(),
            outputs: Vec::new(),
            configured: Vec::new(),
            locked: false,
            finished: false,
            buffers: BufferCache::default(),
            state: crate::state::LockState::default(),
            input: crate::seat::SeatInput::default(),
            outcomes: None,
            outcome_wake: None,
            abandoned_outcomes: Vec::new(),
            username: String::new(),
            shown_minute: None,
            settings: crate::settings::LockSettings::default(),
            authenticate: std::sync::Arc::new(Box::new(crate::pam::authenticate)),
            worker_slots: crate::pam::WorkerSlots::new(crate::pam::MAX_LIVE_WORKERS),
            view: crate::view::LockView::project(
                &crate::settings::LockSettings::default(),
                None,
                "",
                &crate::secret::PasswordBuffer::default(),
                crate::state::Status::Idle,
                false,
            ),
            unlock: false,
            dirty: false,
            last_activity: Instant::now(),
            saver_next_frame: None,
            saver_callbacks: Vec::new(),
            saver_frames: std::collections::BTreeMap::new(),
            fractional_manager: None,
            viewporter: None,
            scales: Vec::new(),
        }
    }

    /// Requests the lock and one lock surface per output.
    ///
    /// # Errors
    /// Returns [`LockError::NoGlobal`] when the compositor does not offer the protocol, and
    /// [`LockError::Connect`] when the connection or registry handshake fails.
    pub fn lock(
        &mut self,
        connection: &Connection,
    ) -> Result<(wayland_client::EventQueue<Self>, QueueHandle<Self>), LockError> {
        // Lock-screen probes must not reuse pre-lock backend decisions cached in this process.
        flamewm_session_core::invalidate_session_probes();
        let (globals, mut queue) = registry_queue_init::<Self>(connection)
            .map_err(|error| LockError::Connect(error.to_string()))?;
        let qh = queue.handle();

        let manager = globals
            .bind::<ExtSessionLockManagerV1, _, _>(&qh, 1..=1, ())
            .map_err(|_| LockError::NoGlobal)?;

        let compositor = globals
            .contents()
            .clone_list()
            .into_iter()
            .find(|global| global.interface == "wl_compositor")
            .map(|global| {
                globals.registry().bind::<WlCompositor, _, _>(
                    global.name,
                    global.version.min(6),
                    &qh,
                    (),
                )
            })
            .ok_or_else(|| LockError::Connect("no wl_compositor".to_string()))?;
        let shm = globals
            .contents()
            .clone_list()
            .into_iter()
            .find(|global| global.interface == "wl_shm")
            .map(|global| {
                globals
                    .registry()
                    .bind::<WlShm, _, _>(global.name, global.version.min(1), &qh, ())
            })
            .ok_or_else(|| LockError::Connect("no wl_shm".to_string()))?;

        // The seat carries the password: without it the lock could never be unlocked. Binding it
        // makes the compositor send its capabilities, and this roundtrip dispatches them, so
        // `Dispatch<WlSeat>` creates the keyboard and pointer before the lock is requested. A
        // compositor sends key events only to a client that already holds a keyboard when it gives
        // the lock surface focus, and it may never send motion to wake the saver before a pointer
        // exists. `get_keyboard` is a protocol error on a seat that never advertised one, so neither
        // object is requested blindly. The roundtrip also comes before the output list below, so an
        // output announced while it runs is in that list and gets a lock surface.
        if globals.bind::<WlSeat, _, _>(&qh, 1..=9, ()).is_ok() {
            queue
                .roundtrip(self)
                .map_err(|error| LockError::Protocol(error.to_string()))?;
        }

        let outputs: Vec<(u32, WlOutput)> = globals
            .contents()
            .clone_list()
            .into_iter()
            .filter(|global| global.interface == "wl_output")
            .map(|global| {
                let output = globals.registry().bind::<WlOutput, _, _>(
                    global.name,
                    global.version.min(4),
                    &qh,
                    (),
                );
                (global.name, output)
            })
            .collect();

        // Optional scale globals. Without both, surfaces keep the logical buffer they always had.
        self.fractional_manager = globals
            .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
            .ok();
        self.viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();

        let lock = manager.lock(&qh, ());
        // Surfaces must exist before the lock confirms, so create them now.
        for (name, output) in outputs {
            let surface = compositor.create_surface(&qh, ());
            let lock_surface = lock.get_lock_surface(&surface, &output, &qh, ());
            let scale = self.scale_objects(&surface, &qh);
            self.scales.push(scale);
            self.outputs.push((name, output.clone()));
            self.pending.push((surface, lock_surface, output));
        }

        self.compositor = Some(compositor);
        self.shm = Some(shm);
        self.lock = Some(lock);
        Ok((queue, qh))
    }

    /// Attaches a freshly painted frame to `surface` and commits it. `Ok(false)` means the frame
    /// was not painted: every buffer is still held by the compositor (the repaint is deferred until
    /// a release), or a saver frame still waits for this surface's frame callback.
    fn present(
        &mut self,
        surface: &ConfiguredSurface,
        qh: &QueueHandle<Self>,
    ) -> Result<bool, LockError> {
        // An empty surface has no pixels to show; this keeps a zero-sized pool from ever being created.
        if !paintable(surface.width, surface.height) {
            return Ok(false);
        }
        // The frame is painted in device pixels. The viewport, when there is one, maps it back onto
        // the logical size the compositor configured.
        let (device_width, device_height) = self.device_size(surface);
        let viewport = self
            .scale_entry(&surface.surface.id())
            .and_then(|entry| entry.viewport.clone());
        let shm = self.shm.as_ref().ok_or(LockError::NoGlobal)?;
        let saver = self.saver_next_frame.is_some();
        let surface_id = surface.surface.id();
        // A saver frame waits for the callback of the one before it on this surface. Checked before
        // a buffer is reserved, so a held frame neither marks the arena deferred nor takes a buffer.
        if saver && self.saver_callbacks.iter().any(|(id, _)| *id == surface_id) {
            return Ok(false);
        }
        // Acquire first: a frame with no free buffer to go into is never painted and thrown away.
        // A miss marks the arena deferred, so the caller keeps the dirty flag and retries.
        let Some(slot) = self.buffers.acquire(shm, qh, device_width, device_height)? else {
            return Ok(false);
        };
        // Each source is only read below. A screensaver frame stays in the pool and is handed out
        // by shared handle, so it is never copied here; a painted frame is owned by this call.
        let owned: Frame;
        let shared: std::sync::Arc<Vec<u8>>;
        let (width, height, rgba): (u32, u32, &[u8]) = if saver {
            let now = Instant::now();
            let settings = &self.settings.saver;
            shared = self
                .saver_frames
                .entry((device_width, device_height))
                .or_insert_with(|| {
                    crate::ribbons::RibbonFrames::new(device_width, device_height, settings, now)
                })
                .frame_shared(now);
            (device_width, device_height, shared.as_slice())
        } else {
            match (self.frame)(&self.view, device_width, device_height) {
                Ok(frame) => {
                    owned = frame;
                    (owned.width, owned.height, owned.pixels.as_slice())
                }
                Err(error) => {
                    self.buffers.release_acquired(&slot);
                    return Err(LockError::Paint(error));
                }
            }
        };
        if width != device_width || height != device_height {
            self.buffers.release_acquired(&slot);
            return Err(LockError::Paint(format!(
                "frame is {width}x{height} but the surface is {device_width}x{device_height}"
            )));
        }
        // The RGBA -> ARGB channel swap happens inside `write`, in the same pass as the copy.
        if let Err(error) = self.buffers.write(&slot, rgba) {
            self.buffers.release_acquired(&slot);
            return Err(LockError::Protocol(format!("write shm buffer: {error}")));
        }
        surface.surface.attach(Some(&slot.buffer), 0, 0);
        surface
            .surface
            .damage_buffer(0, 0, device_width as i32, device_height as i32);
        if let Some(viewport) = &viewport {
            viewport.set_destination(surface.width as i32, surface.height as i32);
        }
        if saver {
            // The next saver frame on this surface waits for this callback. The compositor answers
            // it once the frame is shown, and withholds it while the output is powered off.
            let callback = surface.surface.frame(qh, ());
            self.saver_callbacks.push((surface_id, callback));
        }
        surface.surface.commit();
        Ok(true)
    }

    /// The device-pixel size a configured surface is painted at: its logical size at the scale the
    /// compositor prefers for it. Without a fractional scale that is the logical size.
    fn device_size(&self, surface: &ConfiguredSurface) -> (u32, u32) {
        let scale = self.scale_120(&surface.surface.id());
        (
            device_length(surface.width, scale),
            device_length(surface.height, scale),
        )
    }

    /// The scale objects of a lock surface this lock created, if it has any.
    fn scale_entry(&self, surface: &ObjectId) -> Option<&SurfaceScale> {
        self.scales.iter().find(|entry| entry.surface == *surface)
    }

    /// The scale a lock surface is painted at, in 120ths. A surface with no scale objects is 1x.
    fn scale_120(&self, surface: &ObjectId) -> u32 {
        self.scale_entry(surface)
            .map_or(SCALE_ONE, |entry| entry.scale_120)
    }

    /// The scale objects for a new lock surface. A viewport and a fractional scale come as a pair:
    /// without both, the surface keeps the logical buffer it always had.
    fn scale_objects(&self, surface: &WlSurface, qh: &QueueHandle<Self>) -> SurfaceScale {
        let (fractional, viewport) =
            match (self.fractional_manager.as_ref(), self.viewporter.as_ref()) {
                (Some(manager), Some(viewporter)) => (
                    Some(manager.get_fractional_scale(surface, qh, surface.id())),
                    Some(viewporter.get_viewport(surface, qh, ())),
                ),
                _ => (None, None),
            };
        SurfaceScale {
            surface: surface.id(),
            fractional,
            viewport,
            scale_120: SCALE_ONE,
        }
    }
}

/// The hour and minute a clock paint shows, or `None` when no time is available.
fn clock_minute(now: Option<crate::native_time::LocalTime>) -> Option<(u8, u8)> {
    now.map(|time| (time.hour, time.minute))
}

/// Whether the clock on screen (`shown`) is out of date against `now`.
fn minute_changed(shown: Option<(u8, u8)>, now: Option<crate::native_time::LocalTime>) -> bool {
    clock_minute(now) != shown
}

/// Whether a global announced by the registry needs a lock surface of its own. Only an output
/// that appears after the lock was requested, while it is still live, is covered here: outputs
/// present at `lock` time get their surfaces there. Precedent: ext-session-lock-v1 leaves the
/// per-output surface to the client, and Vela's `lock/main.cpp` covers every active output.
pub(crate) fn covers_late_output(interface: &str, lock_requested: bool, finished: bool) -> bool {
    interface == "wl_output" && lock_requested && !finished
}

/// Removes the output bound under registry `name`, returning it when this lock tracked it.
fn take_output<T>(outputs: &mut Vec<(u32, T)>, name: u32) -> Option<T> {
    let index = outputs.iter().position(|(bound, _)| *bound == name)?;
    Some(outputs.swap_remove(index).1)
}

/// Destroys a lock surface and its `wl_surface`. The role object goes first, as the protocol
/// expects: the compositor drops the surface's role before the surface itself is destroyed.
fn destroy_lock_surface(surface: &WlSurface, lock_surface: &ExtSessionLockSurfaceV1) {
    lock_surface.destroy();
    surface.destroy();
}

impl Dispatch<WlRegistry, GlobalListContents> for LockClient {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: RegistryEvent,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            // Outputs present at `lock` time were read from the list there. A hotplugged output gets
            // its lock surface here, or it would stay blank with no password prompt.
            RegistryEvent::Global {
                name,
                interface,
                version,
            } => {
                if !covers_late_output(&interface, state.lock.is_some(), state.finished) {
                    return;
                }
                let (Some(compositor), Some(lock)) = (state.compositor.clone(), state.lock.clone())
                else {
                    return;
                };
                let output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, ());
                let surface = compositor.create_surface(qh, ());
                let lock_surface = lock.get_lock_surface(&surface, &output, qh, ());
                let scale = state.scale_objects(&surface, qh);
                state.scales.push(scale);
                state.outputs.push((name, output.clone()));
                state.pending.push((surface, lock_surface, output));
            }
            // An unplugged output takes its lock surface with it; the lock itself stays held.
            RegistryEvent::GlobalRemove { name } => state.remove_output(name),
            _ => {}
        }
    }
}

impl Dispatch<WlCompositor, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WlCompositor,
        _: wayland_client::protocol::wl_compositor::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSurface, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wayland_client::protocol::wl_surface::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: wayland_client::protocol::wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShm, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: wayland_client::protocol::wl_shm::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShmPool, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: wayland_client::protocol::wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for LockClient {
    fn event(
        state: &mut Self,
        buffer: &WlBuffer,
        event: BufferEvent,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The generated event enum is non-exhaustive; a future event needs no action here.
        if let BufferEvent::Release = event
            && state.buffers.release(buffer)
            && state.buffers.deferred
        {
            // A frame was skipped while every buffer was busy. Now that one is free,
            // the next loop turn can present the newest state into it.
            state.dirty = true;
        }
    }
}

impl Dispatch<WlCallback, ()> for LockClient {
    fn event(
        state: &mut Self,
        callback: &WlCallback,
        event: CallbackEvent,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // `done` releases the surface that asked for it. The compositor destroys the callback after
        // it, and a callback the saver has already forgotten matches nothing and is ignored.
        if let CallbackEvent::Done { .. } = event {
            let id = callback.id();
            state
                .saver_callbacks
                .retain(|(_, pending)| pending.id() != id);
        }
    }
}

impl Dispatch<ExtSessionLockManagerV1, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &ExtSessionLockManagerV1,
        _: wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockV1, ()> for LockClient {
    fn event(
        state: &mut Self,
        _: &ExtSessionLockV1,
        event: LockEvent,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            LockEvent::Locked => {
                flamewm_api::diag_eprintln!("flamewm-lock: session locked; painting lock surfaces");
                state.locked = true;
            }
            LockEvent::Finished => state.finished = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, ()> for LockClient {
    fn event(
        state: &mut Self,
        surface: &ExtSessionLockSurfaceV1,
        event: LockSurfaceEvent,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let LockSurfaceEvent::Configure {
            serial,
            width,
            height,
        } = event
        else {
            return;
        };
        // A surface retired by an unplugged output is already destroyed. Acking it would be a
        // protocol error, and a configure that raced the unplug must not end the lock.
        let known = state
            .pending
            .iter()
            .any(|(_, lock_surface, _)| lock_surface == surface)
            || state
                .configured
                .iter()
                .any(|configured| &configured.lock_surface == surface);
        if !known {
            return;
        }
        // The spec sets no meaning for a zero size, and an empty buffer cannot be shown. Leaving this
        // configure unacked keeps the last acked size the one last painted, so a later repaint never
        // commits a size the compositor has not acked; the next non-zero configure paints as usual.
        if !paintable(width, height) {
            flamewm_api::diag_eprintln!(
                "flamewm-lock: ignoring a {width}x{height} lock surface configure"
            );
            return;
        }
        surface.ack_configure(serial);
        // Find the surface this configure belongs to and paint it.
        let Some(index) = state
            .pending
            .iter()
            .position(|(_, lock_surface, _)| lock_surface == surface)
        else {
            state.reconfigure(surface, width, height, qh);
            return;
        };
        let (wl_surface, lock_surface, output) = state.pending.remove(index);
        let configured = ConfiguredSurface {
            surface: wl_surface,
            lock_surface,
            output,
            width,
            height,
        };
        if let Err(error) = state.present(&configured, qh) {
            flamewm_api::diag_eprintln!("flamewm-lock: {error}");
            state.finished = true;
            return;
        }
        let (device_width, device_height) = state.device_size(&configured);
        flamewm_api::diag_eprintln!(
            "flamewm-lock: presented lock surface {}x{} ({}x{} device pixels)",
            configured.width,
            configured.height,
            device_width,
            device_height
        );
        state.configured.push(configured);
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WpFractionalScaleManagerV1,
        _: wp_fractional_scale_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewporter, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WpViewporter,
        _: wp_viewporter::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for LockClient {
    fn event(
        _: &mut Self,
        _: &WpViewport,
        _: wp_viewport::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, ObjectId> for LockClient {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        surface: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        // A zero or oversized scale is not used; the one already painted stays.
        if scale == 0 || scale > MAX_SCALE_120 {
            return;
        }
        let Some(entry) = state
            .scales
            .iter_mut()
            .find(|entry| entry.surface == *surface)
        else {
            return;
        };
        // A new scale repaints the surface at its next turn; the loop repaints configured surfaces only.
        if entry.scale_120 != scale {
            entry.scale_120 = scale;
            state.dirty = true;
        }
    }
}

/// Locks the session and runs the Wayland lock loop until the compositor ends it.
///
/// `frame` produces the pixels for each configured surface, at that surface's device-pixel size;
/// the caller supplies the document.
///
/// # Errors
/// Returns [`LockError`] when the connection, the global, the handshake or a paint fails.
pub fn run<L, F>(load_settings: L, username: &str, frame: F) -> Result<(), LockError>
where
    L: FnOnce() -> crate::settings::LockSettings + 'static,
    F: FnMut(&crate::view::LockView, u32, u32) -> Result<Frame, String> + 'static,
{
    run_with(
        load_settings,
        username,
        Box::new(crate::pam::authenticate),
        frame,
    )
}

/// How a typed secret is checked. The real presenter uses PAM; a test can substitute a closure
/// so the unlock path is exercisable without a live account.
pub type Authenticator = Box<dyn Fn(&str, &str) -> crate::pam::Outcome + Send + Sync + 'static>;

/// Runs the presenter with an injected authenticator.
pub fn run_with<L, F>(
    load_settings: L,
    username: &str,
    authenticate: Authenticator,
    frame: F,
) -> Result<(), LockError>
where
    L: FnOnce() -> crate::settings::LockSettings + 'static,
    F: FnMut(&crate::view::LockView, u32, u32) -> Result<Frame, String> + 'static,
{
    let result = run_with_inner(load_settings, username, authenticate, frame);
    if let Err(ref error) = result {
        crate::pam::record_failure(
            "lock-protocol",
            format!("session lock unavailable: {error}"),
        );
    }
    result
}

/// The protocol loop itself. Every failure returns to [`run_with`] for exactly one record.
fn run_with_inner<L, F>(
    load_settings: L,
    username: &str,
    authenticate: Authenticator,
    frame: F,
) -> Result<(), LockError>
where
    L: FnOnce() -> crate::settings::LockSettings + 'static,
    F: FnMut(&crate::view::LockView, u32, u32) -> Result<Frame, String> + 'static,
{
    let connection =
        Connection::connect_to_env().map_err(|error| LockError::Connect(error.to_string()))?;
    let mut client = LockClient::new(Box::new(frame));
    client.username = username.to_string();
    client.authenticate = std::sync::Arc::new(authenticate);
    // The lock is requested before any settings work: the session is covered only once the
    // compositor confirms the lock, so a slow settings service must never delay this request.
    // The keyboard is already created inside `lock()`, so input is captured before the settings wait.
    let (mut queue, _qh) = client.lock(&connection)?;
    connection
        .flush()
        .map_err(|error| LockError::Protocol(error.to_string()))?;
    client.settings = load_settings();
    client.last_activity = Instant::now();
    let now = crate::native_time::local_now();
    client.shown_minute = clock_minute(now);
    client.view = crate::view::LockView::project(
        &client.settings,
        now,
        username,
        client.state.password(),
        client.state.status(),
        false,
    );

    // Dispatch until the session is unlocked or the compositor ends the lock. Configures arrive
    // here (each paints its surface) and so does keyboard input, which is what makes the lock
    // openable at all.
    loop {
        if client.unlock {
            // Authentication already succeeded; retire cached probes before the unlock
            // is released and this loop returns, so no post-unlock probe reuses them.
            flamewm_session_core::invalidate_session_probes();
            client.release_lock();
            connection
                .flush()
                .map_err(|error| LockError::Protocol(error.to_string()))?;
            // ext-session-lock-v1 has no event that acknowledges `unlock`: the request is
            // asynchronous, so the compositor answers it and any protocol error it raises (an
            // unlock before `locked`, or a request on a surface the compositor already destroyed)
            // only surfaces on a later dispatch. Round-trip before exiting, so the compositor
            // processes the unlock and a refused request fails here instead of vanishing with the
            // socket. Exiting without it, or after a dispatch error, would report an unlock the
            // protocol never confirmed.
            queue
                .roundtrip(&mut client)
                .map_err(|error| LockError::Protocol(error.to_string()))?;
            return Ok(());
        }
        if client.finished {
            // A refused or ended lock is a failure, never a silent successful exit.
            return Err(LockError::Refused);
        }
        // A PAM outcome can land while no event is pending, so check before blocking.
        client.poll_outcome();
        client.tick_clock();
        client.tick_authentication(Instant::now());
        client.advance_saver(Instant::now());
        client.tick_repeat(Instant::now());
        if client.dirty && !client.configured.is_empty() {
            client.dirty = false;
            client.repaint(&queue.handle());
        }
        if client.unlock {
            continue;
        }

        if let Err(error) = queue.dispatch_pending(&mut client) {
            return Err(LockError::Protocol(error.to_string()));
        }
        if client.dirty && !client.configured.is_empty() {
            client.dirty = false;
            client.repaint(&queue.handle());
        }
        connection
            .flush()
            .map_err(|error| LockError::Protocol(error.to_string()))?;
        if let Some(guard) = connection.prepare_read() {
            let wait = client.wait_duration(Instant::now());
            let (readable, _verdict) =
                wait_readable(&connection, client.outcome_wake.as_ref(), wait);
            if readable && let Err(error) = guard.read() {
                return Err(LockError::Protocol(error.to_string()));
            }
            // Dropping the guard cancels the read; the loop re-dispatches next turn.
        }
    }
}

impl Dispatch<WlSeat, ()> for LockClient {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: SeatEvent,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let SeatEvent::Capabilities { capabilities } = event else {
            return;
        };
        let WEnum::Value(capabilities) = capabilities else {
            return;
        };
        // Each capability is acquired when the seat advertises it and released when it withdraws it,
        // so a replugged keyboard or mouse gets a fresh object and no stale one stays held.
        match capability_change(
            capabilities.contains(wayland_client::protocol::wl_seat::Capability::Pointer),
            state.pointer.is_some(),
        ) {
            CapabilityChange::Acquire => state.pointer = Some(seat.get_pointer(qh, ())),
            CapabilityChange::Release => state.release_pointer(),
            CapabilityChange::Keep => {}
        }
        match capability_change(
            advertises_keyboard(capabilities),
            state.input.has_keyboard(),
        ) {
            CapabilityChange::Acquire => state.input.keyboard = Some(seat.get_keyboard(qh, ())),
            CapabilityChange::Release => state.release_keyboard(),
            CapabilityChange::Keep => {}
        }
        match capability_change(
            capabilities.contains(wayland_client::protocol::wl_seat::Capability::Touch),
            state.touch.is_some(),
        ) {
            CapabilityChange::Acquire => state.touch = Some(seat.get_touch(qh, ())),
            CapabilityChange::Release => state.release_touch(),
            CapabilityChange::Keep => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for LockClient {
    fn event(
        state: &mut Self,
        keyboard: &WlKeyboard,
        event: wayland_client::protocol::wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Only the keyboard the lock holds may feed the password. A released keyboard can still
        // deliver events on a seat older than version 3, which has no release request to stop them.
        if !state
            .input
            .keyboard
            .as_ref()
            .is_some_and(|held| held.id() == keyboard.id())
        {
            return;
        }
        // Consume the first press that wakes the saver; it must never enter the password.
        if matches!(
            event,
            wayland_client::protocol::wl_keyboard::Event::Key {
                state: WEnum::Value(wayland_client::protocol::wl_keyboard::KeyState::Pressed),
                ..
            }
        ) && state.activity(Instant::now())
        {
            return;
        }
        // Collect the keys first: the handler needs `&mut self` for repaint and submit. The keys are
        // typed password text, so the batch is wiped after use and `push_key` wipes any grown block.
        let mut keys = Vec::new();
        let caps_before = state.input.caps_lock();
        state.input.handle(event, |key| push_key(&mut keys, key));
        // A Caps Lock toggle changes the status hint, so the next turn must repaint.
        state.dirty |= state.input.caps_lock() != caps_before;
        if keys.is_empty() {
            return;
        }
        for &key in &keys {
            state.apply_key(key);
        }
        wipe_keys(&mut keys);
    }
}

impl Dispatch<wayland_client::protocol::wl_pointer::WlPointer, ()> for LockClient {
    fn event(
        state: &mut Self,
        pointer: &wayland_client::protocol::wl_pointer::WlPointer,
        event: wayland_client::protocol::wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_pointer::{ButtonState, Event};
        // Only the pointer the lock holds may wake the saver. A released pointer can still deliver
        // events on a seat older than version 3, which has no release request to stop them.
        if !state
            .pointer
            .as_ref()
            .is_some_and(|held| held.id() == pointer.id())
        {
            return;
        }
        match event {
            Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => state.pointer_at = Some((surface.id(), surface_x, surface_y)),
            Event::Leave { .. } => state.pointer_at = None,
            Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.activity(Instant::now());
                if let Some(at) = state.pointer_at.as_mut() {
                    at.1 = surface_x;
                    at.2 = surface_y;
                }
            }
            Event::Button {
                button,
                state: button_state,
                ..
            } => {
                // The press that wakes the saver is consumed, as the keyboard's first press is: it
                // must not also press a key or the button under it.
                let woke = state.activity(Instant::now());
                match button_state {
                    WEnum::Value(ButtonState::Pressed) if button == BTN_LEFT && !woke => {
                        if let Some((surface, x, y)) = state.pointer_at.clone() {
                            state.press_at(&surface, x, y);
                        }
                    }
                    WEnum::Value(ButtonState::Released) if button == BTN_LEFT => {
                        state.release_press();
                    }
                    _ => {}
                }
            }
            Event::Axis { .. } => {
                state.activity(Instant::now());
            }
            _ => {}
        }
    }
}

impl Dispatch<wayland_client::protocol::wl_touch::WlTouch, ()> for LockClient {
    fn event(
        state: &mut Self,
        touch: &wayland_client::protocol::wl_touch::WlTouch,
        event: wayland_client::protocol::wl_touch::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_touch::Event;
        // Only the touch device the lock holds may act, as for the pointer.
        if !state
            .touch
            .as_ref()
            .is_some_and(|held| held.id() == touch.id())
        {
            return;
        }
        // The first touch point acts as the left button. The down that wakes the saver is consumed.
        match event {
            Event::Down { surface, x, y, .. } => {
                if !state.activity(Instant::now()) {
                    state.press_at(&surface.id(), x, y);
                }
            }
            Event::Up { .. } | Event::Cancel => state.release_press(),
            _ => {}
        }
    }
}

impl LockClient {
    /// Resets the idle clock and restores the password prompt after the saver.
    fn activity(&mut self, now: Instant) -> bool {
        self.last_activity = now;
        if self.saver_next_frame.take().is_some() {
            self.saver_frames.clear();
            // The prompt draws at once and never waits on these; a later saver starts a new chain.
            self.saver_callbacks.clear();
            self.dirty = true;
            true
        } else {
            false
        }
    }

    fn saver_deadline(&self) -> Option<Instant> {
        let saver = &self.settings.saver;
        (saver.ribbons() && saver.after_lock_minutes > 0 && self.outcomes.is_none()).then(|| {
            self.last_activity + Duration::from_secs(u64::from(saver.after_lock_minutes) * 60)
        })
    }

    /// Marks a saver frame due once the cadence floor has passed and some lock surface is free of
    /// callbacks. The floor only caps the rate; the compositor's `done` paces the frames.
    fn advance_saver(&mut self, now: Instant) {
        if let Some(next) = self.saver_next_frame
            && now >= next
            && self.saver_surface_free()
        {
            let pixels = self
                .configured
                .iter()
                .map(|s| {
                    let (width, height) = self.device_size(s);
                    u64::from(width) * u64::from(height)
                })
                .sum();
            let interval = crate::ribbons::frame_interval(pixels);
            self.saver_next_frame = Some(next_saver_frame(next, now, interval));
            self.dirty = true;
        } else if self.saver_next_frame.is_none()
            && self.saver_deadline().is_some_and(|at| now >= at)
        {
            self.saver_next_frame = Some(now);
            self.dirty = true;
        }
    }

    /// Whether some lock surface has no saver frame callback outstanding.
    fn saver_surface_free(&self) -> bool {
        self.configured.iter().any(|surface| {
            let id = surface.surface.id();
            !self
                .saver_callbacks
                .iter()
                .any(|(pending, _)| *pending == id)
        })
    }

    /// How long the loop may sleep for the saver. While every surface waits on a callback, its
    /// `done` wakes the loop, so the saver arms no timer of its own.
    fn saver_wait(&self, now: Instant) -> Option<Duration> {
        match self.saver_next_frame {
            Some(next) => self
                .saver_surface_free()
                .then(|| next.saturating_duration_since(now)),
            None => self
                .saver_deadline()
                .map(|at| at.saturating_duration_since(now)),
        }
    }

    fn wait_duration(&self, now: Instant) -> Option<Duration> {
        [
            // Only a running check sleeps without a timer: its verdict wakes the loop. A check that is
            // "Still checking" or cancelled still needs the minute clock.
            wait_for(
                self.outcomes.is_some()
                    && self.state.status() == crate::state::Status::Authenticating,
            ),
            self.state
                .still_checking_deadline()
                .map(|at| at.saturating_duration_since(now)),
            self.saver_wait(now),
            self.repeat
                .next_at()
                .map(|at| at.saturating_duration_since(now)),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Releases the keyboard the seat withdrew. The password typed so far stays in the lock state.
    /// Caps Lock is cleared with the decoder, so the status hint must repaint when it was on.
    fn release_keyboard(&mut self) {
        let caps_before = self.input.caps_lock();
        if let Some(keyboard) = self.input.drop_keyboard()
            && keyboard.version() >= 3
        {
            keyboard.release();
        }
        if caps_before {
            self.dirty = true;
        }
    }

    /// Releases the pointer the seat withdrew. Clearing the field is what lets a replugged mouse get
    /// a new object; the protocol release is sent where the seat version supports it.
    fn release_pointer(&mut self) {
        if let Some(pointer) = self.pointer.take()
            && pointer.version() >= 3
        {
            pointer.release();
        }
    }

    /// Releases the touch device the seat withdrew, with the same protocol release as the pointer.
    fn release_touch(&mut self) {
        if let Some(touch) = self.touch.take()
            && touch.version() >= 3
        {
            touch.release();
        }
    }

    /// A press at `(x, y)` on `surface`, in logical pixels: the control under it acts. Submit logs
    /// in, the keyboard button opens or closes the keyboard, and a key types. Nothing else on the
    /// lock takes a press.
    fn press_at(&mut self, surface: &ObjectId, x: f64, y: f64) {
        let Some(configured) = self
            .configured
            .iter()
            .find(|configured| configured.surface.id() == *surface)
        else {
            return;
        };
        // The layout is hit-tested on the device-pixel grid the frame was painted on.
        let (width, height) = self.device_size(configured);
        let x = device_point(x, width, configured.width);
        let y = device_point(y, height, configured.height);
        let hit = document::hit_test(&self.keyboard, width, height, x, y);
        match hit {
            Some(Hit::Submit) => self.apply_key(crate::state::Key::Enter),
            Some(Hit::KeyboardButton) => {
                self.keyboard.toggle();
                self.dirty = true;
            }
            Some(Hit::Key(action)) => self.press_key(action),
            None => {}
        }
    }

    /// Applies one on-screen key. The keyboard's state decides what it means; the result goes through
    /// the same path as a physical key. A Backspace starts its repeat.
    fn press_key(&mut self, action: crate::osk::Action) {
        if Repeat::repeats(action) {
            self.repeat.start(Instant::now());
        }
        self.dirty = true;
        let key = match self.keyboard.press(action) {
            crate::osk::Effect::None => return,
            crate::osk::Effect::Char(c) => crate::state::Key::Char(c),
            crate::osk::Effect::Backspace => crate::state::Key::Backspace,
            crate::osk::Effect::Enter => crate::state::Key::Enter,
        };
        self.apply_key(key);
    }

    /// Ends a press: stops any on-screen key repeat.
    fn release_press(&mut self) {
        self.repeat.stop();
    }

    /// Applies the Backspace presses a held on-screen key has earned since the last loop turn.
    fn tick_repeat(&mut self, now: Instant) {
        for _ in 0..self.repeat.due(now) {
            self.apply_key(crate::state::Key::Backspace);
        }
    }

    /// Applies one decoded key: edits the password, submits, or arms a repaint.
    fn apply_key(&mut self, key: crate::state::Key) {
        use crate::state::{Effect, Status};
        let now = std::time::Instant::now();
        let was_checking = self.state.status() == Status::StillChecking;
        let effect = self.state.key(key, now);
        if was_checking && self.state.status() != Status::StillChecking {
            // Escape cancelled the attempt. Stop listening for its wake now, so a worker that never
            // returns cannot hold the minute clock off. Its verdict is still charged to the backoff when
            // it arrives (see `drain_abandoned`), and it never unlocks.
            if let Some(rx) = self.outcomes.take() {
                self.abandoned_outcomes.push(rx);
            }
            self.outcome_wake = None;
        }
        match effect {
            Effect::None => {}
            Effect::Edited => self.dirty = true,
            Effect::Submit => {
                self.dirty = true;
                self.submit();
            }
        }
    }

    /// Marks the lock for repaint once the local minute differs from the one on screen.
    fn tick_clock(&mut self) {
        if minute_changed(self.shown_minute, crate::native_time::local_now()) {
            self.dirty = true;
        }
    }

    /// Moves the typed secret to the PAM worker and enters the authenticating state.
    fn submit(&mut self) {
        // The slot is claimed before the password leaves the field. With every slot taken the typed
        // text stays where it is and nothing new is shown; the same submit works once a worker returns.
        let Some(slot) = crate::pam::WorkerSlot::claim(&self.worker_slots) else {
            return;
        };
        let secret = self.state.begin_authentication(std::time::Instant::now());
        let attempt = self.state.attempt();
        let user = self.username.clone();
        let authenticate = std::sync::Arc::clone(&self.authenticate);
        let (tx, rx) = std::sync::mpsc::channel();
        // The wake pair is created first: without it the loop could not learn of a verdict
        // without polling, so a failure here is treated like a failed spawn.
        let spawned = match std::os::unix::net::UnixStream::pair() {
            Ok((mut wake_tx, wake_rx)) => {
                self.outcomes = Some(rx);
                self.outcome_wake = Some(wake_rx);
                std::thread::Builder::new()
                    .name("flamewm-lock-pam".to_string())
                    .spawn(move || {
                        let outcome = authenticate(&user, secret.as_str());
                        // The slot goes back before the verdict is sent, so a verdict the loop has
                        // applied always finds a free slot.
                        drop(slot);
                        drop(secret);
                        let _ = tx.send((attempt, outcome));
                        // The byte follows the send, so a woken loop always finds the verdict.
                        // `write_all` retries an interrupted write, so the wake cannot be lost while
                        // the verdict waits with no timer. A dead worker drops `wake_tx` instead,
                        // and the reader sees hang-up.
                        let _ = std::io::Write::write_all(&mut wake_tx, &[1]);
                    })
                    .is_ok()
            }
            Err(_) => false,
        };
        if !spawned {
            crate::pam::record_failure("pam", "cannot spawn the PAM authentication worker");
            self.outcomes = None;
            self.outcome_wake = None;
            crate::pam::retire_probes_after_attempt(crate::pam::Outcome::Unavailable);
            self.state
                .finish(crate::pam::Outcome::Unavailable, std::time::Instant::now());
            self.dirty = true;
        }
    }

    /// Moves a running attempt to "Still checking" once it passes its threshold, so Escape can
    /// cancel it. Called every loop turn; the wait deadline comes from the same state.
    fn tick_authentication(&mut self, now: std::time::Instant) {
        if self.state.tick(now) {
            self.dirty = true;
        }
    }

    /// Charges the backoff for verdicts of cancelled attempts that have arrived. They never unlock and
    /// never touch the running attempt. A worker that died without a verdict is dropped uncharged.
    fn drain_abandoned(&mut self) {
        let mut late = Vec::new();
        self.abandoned_outcomes.retain(|rx| match rx.try_recv() {
            Ok((_, outcome)) => {
                late.push(outcome);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        let now = std::time::Instant::now();
        for outcome in late {
            // Same probe retirement as the X11 loop, which retires every verdict it reads.
            crate::pam::retire_probes_after_attempt(outcome);
            self.state.finish_abandoned(outcome, now);
        }
    }

    /// Applies a PAM outcome, unlocking when it is the single success path.
    pub(crate) fn poll_outcome(&mut self) {
        self.drain_abandoned();
        let Some(rx) = self.outcomes.as_ref() else {
            return;
        };
        let (attempt, outcome) = match rx.try_recv() {
            Ok(verdict) => verdict,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                // The helper died without a verdict: do not stay in `Authenticating` forever.
                crate::pam::record_failure("pam", "PAM worker exited without an outcome");
                flamewm_api::diag_eprintln!(
                    "flamewm-lock: PAM worker exited without an outcome; screen stays locked"
                );
                (self.state.attempt(), crate::pam::Outcome::Unavailable)
            }
        };
        self.outcomes = None;
        // Dropping the reader leaves the poll with no auth fd, so an idle prompt has no fast wake.
        self.outcome_wake = None;
        // A verdict for a cancelled or superseded attempt is dropped. It cannot unlock, and it
        // must not change the status of the attempt now running.
        if !self.state.attempt_is_current(attempt) {
            flamewm_api::diag_eprintln!("flamewm-lock: dropped a verdict from a cancelled attempt");
            self.state
                .finish_abandoned(outcome, std::time::Instant::now());
            return;
        }
        match outcome {
            crate::pam::Outcome::Unlocked => flamewm_api::diag_eprintln!("flamewm-lock: unlocked"),
            crate::pam::Outcome::Denied => {
                flamewm_api::diag_eprintln!("flamewm-lock: authentication denied");
            }
            crate::pam::Outcome::PasswordExpired => {
                flamewm_api::diag_eprintln!(
                    "flamewm-lock: password expired; change it at a console"
                );
            }
            crate::pam::Outcome::Unavailable => {
                flamewm_api::diag_eprintln!("flamewm-lock: authentication unavailable");
            }
        }
        // The status line is painted from the state; without this repaint the screen would keep
        // showing "Authenticating…" after a backend failure.
        self.dirty = true;
        crate::pam::retire_probes_after_attempt(outcome);
        if self.state.finish(outcome, std::time::Instant::now()) {
            self.unlock = true;
        }
    }

    /// Repaints every configured surface from the current lock state.
    fn repaint(&mut self, qh: &QueueHandle<Self>) {
        self.buffers.deferred = false;
        // Project the live state: the masked dots and the status line follow the keystrokes.
        let now = crate::native_time::local_now();
        self.shown_minute = clock_minute(now);
        self.view = crate::view::LockView::project(
            &self.settings,
            now,
            &self.username,
            self.state.password(),
            self.state.status(),
            self.input.caps_lock(),
        );
        self.view.keyboard = self.keyboard;
        let surfaces = std::mem::take(&mut self.configured);
        for surface in &surfaces {
            if let Err(error) = self.present(surface, qh) {
                flamewm_api::diag_eprintln!("flamewm-lock: {error}");
            }
        }
        for surface in surfaces {
            self.configured.push(surface);
        }
        // A deferred frame is retried by the buffer release that frees a slot
        // (`Dispatch<WlBuffer>`), so no dirty flag is re-armed here. Re-arming it would repaint
        // twice per loop turn with no buffer to paint into.
    }

    /// Repaints a configured surface the compositor resized. The next commit must match the size
    /// just acked, or the compositor raises `dimensions_mismatch`, so this paints at once. The old
    /// size's frame callback is dropped with it: the new frame must not wait on it.
    fn reconfigure(
        &mut self,
        lock_surface: &ExtSessionLockSurfaceV1,
        width: u32,
        height: u32,
        qh: &QueueHandle<Self>,
    ) {
        let Some(index) = self
            .configured
            .iter()
            .position(|configured| &configured.lock_surface == lock_surface)
        else {
            return;
        };
        let mut surface = self.configured.remove(index);
        surface.width = width;
        surface.height = height;
        let id = surface.surface.id();
        self.saver_callbacks.retain(|(pending, _)| *pending != id);
        let painted = self.present(&surface, qh);
        self.configured.insert(index, surface);
        if let Err(error) = painted {
            flamewm_api::diag_eprintln!("flamewm-lock: {error}");
            self.finished = true;
        }
    }

    /// Retires the lock surfaces on an output that was unplugged. The lock stays held and every
    /// other output keeps its surface; with no outputs left the lock simply covers nothing until
    /// one is plugged in and `covers_late_output` gives it a surface.
    fn remove_output(&mut self, name: u32) {
        let Some(output) = take_output(&mut self.outputs, name) else {
            return;
        };
        let (gone_pending, kept_pending): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|(_, _, bound)| *bound == output);
        self.pending = kept_pending;
        let (gone_configured, kept_configured): (Vec<ConfiguredSurface>, Vec<ConfiguredSurface>) =
            std::mem::take(&mut self.configured)
                .into_iter()
                .partition(|configured| configured.output == output);
        self.configured = kept_configured;

        let retired = gone_pending
            .into_iter()
            .map(|(surface, lock_surface, _)| (surface, lock_surface))
            .chain(
                gone_configured
                    .into_iter()
                    .map(|configured| (configured.surface, configured.lock_surface)),
            );
        for (surface, lock_surface) in retired {
            let id = surface.id();
            // The scale objects go with their surface, before the surface itself is destroyed.
            if let Some(index) = self.scales.iter().position(|entry| entry.surface == id) {
                self.scales.swap_remove(index).destroy();
            }
            destroy_lock_surface(&surface, &lock_surface);
            self.saver_callbacks.retain(|(held, _)| *held != id);
        }
        // The protocol asks for `release` once the output is gone (version 3 and later).
        if output.version() >= 3 {
            output.release();
        }
    }

    /// Unlocks the session, which is the only way to leave the lock.
    fn release_lock(&mut self) {
        // `unlock_and_destroy` is required once the compositor sent `locked`; the plain `destroy`
        // request is a protocol error in that state.
        if let Some(lock) = self.lock.take() {
            lock.unlock_and_destroy();
        }
        self.locked = false;
    }
}

/// Next saver cadence floor on a fixed grid. While a frame is on time (less than one interval after
/// `next`) the grid advances by one interval; a stall of a whole interval or more restarts it at
/// `now`, so the saver never bursts frames to catch up.
fn next_saver_frame(next: Instant, now: Instant, interval: Duration) -> Instant {
    if now.saturating_duration_since(next) < interval {
        next + interval
    } else {
        now + interval
    }
}

/// How long the lock loop may sleep on the compositor connection with nothing to do.
///
/// While a password check runs, its verdict arrives on the wake fd, so the loop sleeps with no
/// timer at all. Keys and compositor events wake it directly. At the idle prompt the only timed
/// work is the clock, so the wait ends at the next minute boundary instead of ticking.
fn wait_for(authenticating: bool) -> Option<std::time::Duration> {
    if authenticating {
        None
    } else {
        Some(crate::native_time::minute_timer_delay())
    }
}

fn to_timespec(duration: std::time::Duration) -> rustix::event::Timespec {
    rustix::event::Timespec {
        tv_sec: duration.as_secs() as _,
        tv_nsec: duration.subsec_nanos().into(),
    }
}

/// Blocks until the compositor socket, the PAM verdict fd, or `timeout` wakes the loop.
///
/// Returns `(connection_readable, verdict_ready)`. A poll failure reports neither, and the next
/// dispatch surfaces the real error. The verdict fd also reports hang-up, which is how a worker
/// that died without a verdict wakes the loop.
fn wait_readable(
    connection: &Connection,
    outcome_wake: Option<&std::os::unix::net::UnixStream>,
    timeout: Option<std::time::Duration>,
) -> (bool, bool) {
    use rustix::event::{PollFd, PollFlags, poll};
    let backend = connection.backend();
    let fd = backend.poll_fd();
    let mut fds = vec![PollFd::new(&fd, PollFlags::IN)];
    if let Some(wake) = outcome_wake {
        fds.push(PollFd::new(wake, PollFlags::IN));
    }
    let timespec = timeout.map(to_timespec);
    match poll(&mut fds, timespec.as_ref()) {
        Ok(_) => {
            let ready = |flags: PollFlags| !flags.is_empty();
            let connection_ready = ready(fds[0].revents());
            let verdict_ready = fds.get(1).is_some_and(|fd| ready(fd.revents()));
            (connection_ready, verdict_ready)
        }
        Err(_) => (false, false),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn saver_waits_for_idle_and_waking_input_is_consumed() {
        use super::{Duration, LockClient};
        let mut client = LockClient::new(Box::new(|_, _, _| Err("unused".into())));
        client.settings.saver.mode = crate::settings::SaverMode::Ribbons;
        client.settings.saver.after_lock_minutes = 1;
        let start = client.last_activity;
        client.advance_saver(start + Duration::from_secs(59));
        assert!(client.saver_next_frame.is_none());
        client.advance_saver(start + Duration::from_secs(60));
        assert!(client.saver_next_frame.is_some());
        assert!(client.dirty);
        assert!(client.activity(start + Duration::from_secs(61)));
        assert!(client.saver_next_frame.is_none());
        assert!(!client.activity(start + Duration::from_secs(62)));
        client.settings.saver.after_lock_minutes = 0;
        assert!(client.saver_deadline().is_none());
    }

    #[test]
    fn the_clock_repaints_only_when_the_minute_changes() {
        use crate::native_time::LocalTime;
        let at = |hour, minute| LocalTime {
            year: 2026,
            month: 1,
            day: 1,
            hour,
            minute,
        };
        assert!(!super::minute_changed(Some((13, 7)), Some(at(13, 7))));
        assert!(super::minute_changed(Some((13, 7)), Some(at(13, 8))));
        assert!(super::minute_changed(None, Some(at(0, 0))));
        assert!(!super::minute_changed(None, None));
    }

    #[test]
    fn saver_cadence_grid_advances_on_time_and_never_bursts_after_a_stall() {
        use super::{Duration, Instant, next_saver_frame};
        let interval = Duration::from_millis(16);
        let start = Instant::now();
        assert_eq!(
            next_saver_frame(start, start + Duration::from_millis(1), interval),
            start + interval,
            "an on-time frame advances the grid by one interval"
        );
        assert_eq!(
            next_saver_frame(start, start + Duration::from_millis(15), interval),
            start + interval,
            "a frame late by less than an interval stays on the grid"
        );
        let stalled = start + Duration::from_secs(10);
        assert_eq!(
            next_saver_frame(start, stalled, interval),
            stalled + interval,
            "a stall restarts the grid from now, with no catch-up burst"
        );
    }

    #[test]
    fn a_password_check_waits_on_its_verdict_fd_with_no_timer() {
        assert_eq!(
            super::wait_for(true),
            None,
            "the verdict fd wakes the loop, so an in-flight check arms no timer"
        );
        let idle = super::wait_for(false).expect("the clock needs one wake per minute");
        assert!(idle <= std::time::Duration::from_secs(60), "{idle:?}");
    }

    #[test]
    fn a_worker_byte_wakes_a_poll_on_the_verdict_fd() {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};
        use std::io::Write;
        let (mut worker, lock) = std::os::unix::net::UnixStream::pair().expect("pair");
        let mut fds = [PollFd::new(&lock, PollFlags::IN)];
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        assert_eq!(
            poll(&mut fds, Some(&now)).expect("poll"),
            0,
            "no verdict yet"
        );
        worker.write_all(&[1]).expect("verdict byte");
        assert_eq!(
            poll(&mut fds, Some(&now)).expect("poll"),
            1,
            "the byte wakes the loop"
        );
    }

    #[test]
    fn a_fractional_scale_paints_the_device_grid_and_keeps_the_logical_size() {
        use super::{SCALE_ONE, device_length, device_point};
        assert_eq!(
            device_length(1536, 150),
            1920,
            "1.25x maps 1536 logical to 1920 device"
        );
        assert_eq!(device_length(864, 150), 1080);
        assert_eq!(device_length(1536, 180), 2304, "1.5x");
        assert_eq!(
            device_length(1536, SCALE_ONE),
            1536,
            "1x is the logical size"
        );
        assert_eq!(
            device_length(3, 150),
            4,
            "rounds to the nearest device pixel"
        );
        assert_eq!(
            device_length(1, 150),
            1,
            "a visible surface keeps one device pixel"
        );
        assert_eq!(device_length(0, 150), 0, "an empty surface has no pixels");
        assert_eq!(
            device_point(100.0, 1920, 1536),
            125.0,
            "a pointer lands on the device grid"
        );
        assert_eq!(device_point(0.0, 1920, 1536), 0.0);
    }

    use super::*;
    use crate::state::{Effect, Key, Status};

    #[test]
    fn only_a_live_lock_covers_an_output_announced_later() {
        assert!(covers_late_output("wl_output", true, false));
        assert!(
            !covers_late_output("wl_output", false, false),
            "before lock: lock() covers it"
        );
        assert!(
            !covers_late_output("wl_output", true, true),
            "finished lock takes no surfaces"
        );
        assert!(
            !covers_late_output("wl_seat", true, false),
            "other globals are ignored"
        );
    }

    fn client() -> LockClient {
        LockClient::new(Box::new(|_, width, height| {
            Ok(Frame {
                width,
                height,
                pixels: vec![0u8; (width * height * 4) as usize],
            })
        }))
    }

    /// Starts an attempt the way `submit` does and returns its id, for tests that inject verdicts.
    fn running_attempt(client: &mut LockClient) -> u64 {
        client.state.begin_authentication(Instant::now());
        client.state.attempt()
    }

    #[test]
    fn typing_reaches_the_password_buffer() {
        let mut client = client();
        let now = std::time::Instant::now();
        assert_eq!(client.state.key(Key::Char('s'), now), Effect::Edited);
        assert_eq!(client.state.key(Key::Char('e'), now), Effect::Edited);
        assert_eq!(
            client.state.password().len(),
            2,
            "the field holds the secret"
        );
    }

    #[test]
    fn enter_with_text_submits() {
        let mut client = client();
        let now = std::time::Instant::now();
        client.state.key(Key::Char('x'), now);
        assert_eq!(client.state.key(Key::Enter, now), Effect::Submit);
    }

    #[test]
    fn enter_on_an_empty_field_does_not_submit() {
        // An empty submit would burn a PAM attempt for nothing.
        let mut client = client();
        assert_eq!(
            client.state.key(Key::Enter, std::time::Instant::now()),
            Effect::None
        );
    }

    #[test]
    fn the_view_follows_the_typed_state() {
        let mut client = client();
        let now = std::time::Instant::now();
        client.state.key(Key::Char('a'), now);
        client.view = crate::view::LockView::project(
            &client.settings,
            None,
            "tester",
            client.state.password(),
            client.state.status(),
            false,
        );
        // The projection carries the username so the lock names who it will authenticate.
        assert_eq!(client.view.username, "tester");
    }

    #[test]
    fn a_successful_outcome_requests_an_unlock() {
        let mut client = client();
        let attempt = running_attempt(&mut client);
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        tx.send((attempt, crate::pam::Outcome::Unlocked))
            .expect("send");
        client.poll_outcome();
        assert!(client.unlock, "an unlocked outcome must release the lock");
    }

    #[test]
    fn a_denied_outcome_keeps_the_session_locked() {
        // The single most important invariant: a wrong password never unlocks.
        let mut client = client();
        let attempt = running_attempt(&mut client);
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        tx.send((attempt, crate::pam::Outcome::Denied))
            .expect("send");
        client.poll_outcome();
        assert!(!client.unlock, "a denial must leave the session locked");
        assert_eq!(client.state.status(), Status::Failed);
    }

    #[test]
    fn a_late_unlock_from_a_cancelled_attempt_never_releases_the_lock() {
        let mut client = client();
        let stale = running_attempt(&mut client);
        client.state.cancel_authentication();
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        tx.send((stale, crate::pam::Outcome::Unlocked))
            .expect("send");
        client.poll_outcome();
        assert!(
            !client.unlock,
            "a late unlock from a cancelled attempt must not release the lock"
        );
        assert!(client.outcomes.is_none(), "the stale receiver is dropped");
        assert_eq!(client.state.status(), Status::Idle);
    }

    #[test]
    fn a_late_verdict_from_a_cancelled_attempt_is_drained_and_never_unlocks() {
        let mut client = client();
        let stale = running_attempt(&mut client);
        client.state.cancel_authentication();
        let (tx, rx) = std::sync::mpsc::channel();
        client.abandoned_outcomes.push(rx);
        tx.send((stale, crate::pam::Outcome::Unlocked))
            .expect("send");
        client.poll_outcome();
        assert!(!client.unlock, "a late unlock must not release the lock");
        assert!(
            client.abandoned_outcomes.is_empty(),
            "an arrived verdict is drained"
        );
        assert_eq!(client.state.status(), Status::Idle);
    }

    #[test]
    fn escape_cancel_stops_awaiting_the_abandoned_verdict_and_the_clock_keeps_running() {
        let mut client = client();
        let _ = running_attempt(&mut client);
        let (_verdicts, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        client.outcome_wake = Some(std::os::unix::net::UnixStream::pair().expect("pair").0);
        let checking = Instant::now() + crate::state::AUTH_STILL_CHECKING;
        client.state.tick(checking);
        assert_eq!(client.state.status(), Status::StillChecking);
        assert!(
            client.wait_duration(checking).is_some(),
            "the minute clock must keep ticking while the check is still running"
        );
        client.apply_key(Key::Escape);
        assert_eq!(client.state.status(), Status::Idle);
        assert!(
            client.outcomes.is_none() && client.outcome_wake.is_none(),
            "a cancelled attempt's verdict must not be awaited"
        );
        assert!(
            client.wait_duration(checking).is_some(),
            "a worker that never returns must not stop the minute clock"
        );
    }

    #[test]
    fn an_unavailable_outcome_keeps_the_session_locked() {
        let mut client = client();
        let attempt = running_attempt(&mut client);
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        tx.send((attempt, crate::pam::Outcome::Unavailable))
            .expect("send");
        client.poll_outcome();
        assert!(
            !client.unlock,
            "a missing PAM must leave the session locked"
        );
        assert_eq!(client.state.status(), Status::Unavailable);
    }

    /// Fault injection for the absent-worker branch: the PAM helper exits before it sends a
    /// verdict. The disconnected channel must resolve to `Unavailable`, keep the cover up and
    /// repaint the status line; no `Unlocked` verdict is ever fabricated.
    #[test]
    fn a_pam_worker_that_exits_without_a_verdict_keeps_the_lock() {
        let mut client = client();
        running_attempt(&mut client);
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        drop(tx);
        client.poll_outcome();
        assert!(
            !client.unlock,
            "a worker with no verdict must leave the session locked"
        );
        assert_eq!(client.state.status(), Status::Unavailable);
        assert!(client.dirty, "the unavailable status must be repainted");
    }

    #[test]
    fn an_unplugged_output_is_taken_once_and_the_others_stay_tracked() {
        let mut outputs = vec![(3_u32, "left"), (7, "right")];
        assert_eq!(take_output(&mut outputs, 7), Some("right"));
        assert_eq!(take_output(&mut outputs, 7), None, "a name is taken once");
        assert_eq!(outputs, vec![(3, "left")]);
    }

    #[test]
    fn removing_an_output_this_lock_never_tracked_changes_nothing() {
        let mut client = client();
        client.locked = true;
        client.remove_output(42);
        assert!(client.locked && !client.finished && !client.unlock);
        assert!(client.pending.is_empty() && client.configured.is_empty());
    }

    /// Cancelled attempts whose workers stay blocked must not add workers: the third submit finds
    /// both slots taken, keeps the typed text, and runs once a worker returns.
    #[test]
    fn a_full_worker_pool_keeps_the_password_in_the_field() {
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate_rx);
        let mut client = client();
        client.authenticate = std::sync::Arc::new(Box::new(move |_: &str, _: &str| {
            // Stands in for a stalled PAM module: blocks until the test sends or hangs up.
            let _ = gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv();
            crate::pam::Outcome::Denied
        }));
        let pool = std::sync::Arc::clone(&client.worker_slots);
        let cancel_still_checking = |client: &mut LockClient| {
            client
                .state
                .tick(Instant::now() + crate::state::AUTH_STILL_CHECKING);
            client.apply_key(Key::Escape);
        };

        client.apply_key(Key::Char('a'));
        client.apply_key(Key::Enter);
        cancel_still_checking(&mut client);
        assert_eq!(client.state.status(), Status::Idle);

        client.apply_key(Key::Char('b'));
        client.apply_key(Key::Enter);
        cancel_still_checking(&mut client);

        client.apply_key(Key::Char('c'));
        client.apply_key(Key::Enter);
        assert_eq!(
            client.state.password().as_str(),
            "c",
            "a full pool leaves the typed text in the field"
        );
        assert_eq!(client.state.status(), Status::Idle);
        assert!(
            crate::pam::WorkerSlot::claim(&pool).is_none(),
            "two workers hold both slots"
        );

        gate_tx.send(()).expect("release one worker");
        assert!(
            pool.wait_for_free(Duration::from_secs(5)),
            "a returned worker frees its slot"
        );
        client.apply_key(Key::Enter);
        assert!(
            client.state.password().is_empty(),
            "the next submit takes the password"
        );
        assert_eq!(client.state.status(), Status::Authenticating);
        drop(gate_tx);
    }
}
