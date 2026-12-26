//! Wayland lock client: the protocol side of presenting the lock without X11.
//!
//! `present` turns the lock document into an RGBA8 frame; this module puts that frame on screen.
//! It drives `ext-session-lock-v1` as an ordinary client — connect, lock, and for each configured
//! lock surface attach a shared-memory buffer holding the painted frame.
//!
//! The compositor is the authority: it confirms the lock, decides each surface size, and shows
//! nothing else while the surfaces are up. This code never draws over another client.

use std::os::unix::io::AsFd;
use std::time::{Duration, Instant};
use wayland_client::WEnum;
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::{Event as BufferEvent, WlBuffer};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::{Event as RegistryEvent, WlRegistry};
use wayland_client::protocol::wl_seat::{Event as SeatEvent, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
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

use crate::present::Frame;

/// A lock surface the compositor configured, and the size it asked for.
pub struct ConfiguredSurface {
    pub surface: WlSurface,
    pub lock_surface: ExtSessionLockSurfaceV1,
    pub width: u32,
    pub height: u32,
}

/// What the client state needs from the application: pixels for a configured size.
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

/// Client-side state, owned by the event loop.
pub struct LockClient {
    frame: FrameFn,
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    seat: Option<WlSeat>,
    pointer: Option<wayland_client::protocol::wl_pointer::WlPointer>,
    pub lock: Option<ExtSessionLockV1>,
    /// Lock surfaces created but not yet configured.
    pending: Vec<(WlSurface, ExtSessionLockSurfaceV1, WlOutput)>,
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
    pub(crate) outcomes: Option<std::sync::mpsc::Receiver<crate::pam::Outcome>>,
    /// Read end of the completion wake: the PAM worker writes one byte after it sends its
    /// verdict (or drops its end if it dies), so the loop sleeps on the fd instead of polling.
    pub(crate) outcome_wake: Option<std::os::unix::net::UnixStream>,
    /// User being authenticated.
    pub(crate) username: String,
    /// Hour and minute the clock was last painted with, so the next minute repaints it.
    pub(crate) shown_minute: Option<(u8, u8)>,
    /// Settings the lock paints with.
    pub(crate) settings: crate::settings::LockSettings,
    /// How a submitted password is checked.
    pub(crate) authenticate: std::sync::Arc<Authenticator>,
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
    saver_next_frame: Option<Instant>,
    saver_frames: std::collections::BTreeMap<(u32, u32), crate::ribbons::RibbonFrames>,
}

impl LockClient {
    pub fn new(frame: FrameFn) -> Self {
        Self {
            frame,
            compositor: None,
            shm: None,
            seat: None,
            pointer: None,
            lock: None,
            pending: Vec::new(),
            configured: Vec::new(),
            locked: false,
            finished: false,
            buffers: BufferCache::default(),
            state: crate::state::LockState::default(),
            input: crate::seat::SeatInput::default(),
            outcomes: None,
            outcome_wake: None,
            username: String::new(),
            shown_minute: None,
            settings: crate::settings::LockSettings::default(),
            authenticate: std::sync::Arc::new(Box::new(crate::pam::authenticate)),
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
            saver_frames: std::collections::BTreeMap::new(),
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
        let (globals, queue) = registry_queue_init::<Self>(connection)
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

        let outputs: Vec<WlOutput> = globals
            .contents()
            .clone_list()
            .into_iter()
            .filter(|global| global.interface == "wl_output")
            .map(|global| {
                globals.registry().bind::<WlOutput, _, _>(
                    global.name,
                    global.version.min(4),
                    &qh,
                    (),
                )
            })
            .collect();

        // The seat carries the password: without it the lock could never be unlocked. The
        // keyboard is created now, before the lock is requested, because a compositor only sends
        // key events to a client that already holds a keyboard resource when it gives the lock
        // surface focus. Creating it later would leave the lock permanently deaf.
        let seat = globals.bind::<WlSeat, _, _>(&qh, 1..=9, ()).ok();
        let keyboard = seat.as_ref().map(|seat| seat.get_keyboard(&qh, ()));
        // Bind before requesting the lock, like the keyboard. If the compositor focuses the
        // lock surface before our pointer exists, it may never send motion to wake the saver.
        self.pointer = seat.as_ref().map(|seat| seat.get_pointer(&qh, ()));

        let lock = manager.lock(&qh, ());
        // Surfaces must exist before the lock confirms, so create them now.
        for output in outputs {
            let surface = compositor.create_surface(&qh, ());
            let lock_surface = lock.get_lock_surface(&surface, &output, &qh, ());
            self.pending.push((surface, lock_surface, output));
        }

        self.compositor = Some(compositor);
        self.shm = Some(shm);
        self.seat = seat;
        self.input.keyboard = keyboard;
        self.lock = Some(lock);
        Ok((queue, qh))
    }

    /// Attaches a freshly painted frame to `surface` and commits it. `Ok(false)` means every
    /// buffer is still held by the compositor, so the repaint is deferred until a release.
    fn present(
        &mut self,
        surface: &ConfiguredSurface,
        qh: &QueueHandle<Self>,
    ) -> Result<bool, LockError> {
        let shm = self.shm.clone().ok_or(LockError::NoGlobal)?;
        // Acquire first: a frame with no free buffer to go into is never painted and thrown away.
        // A miss marks the arena deferred, so the caller keeps the dirty flag and retries.
        let Some(slot) = self
            .buffers
            .acquire(&shm, qh, surface.width, surface.height)?
        else {
            return Ok(false);
        };
        let painted = if self.saver_next_frame.is_some() {
            let now = Instant::now();
            let settings = &self.settings.saver;
            let image = self
                .saver_frames
                .entry((surface.width, surface.height))
                .or_insert_with(|| {
                    crate::ribbons::RibbonFrames::new(surface.width, surface.height, settings, now)
                })
                .frame(now);
            Ok(Frame {
                width: image.width,
                height: image.height,
                pixels: image.pixels,
            })
        } else {
            (self.frame)(&self.view, surface.width, surface.height)
        };
        let mut frame = match painted {
            Ok(frame) => frame,
            Err(error) => {
                self.buffers.release_acquired(&slot);
                return Err(LockError::Paint(error));
            }
        };
        if frame.width != surface.width || frame.height != surface.height {
            self.buffers.release_acquired(&slot);
            return Err(LockError::Paint(format!(
                "frame is {}x{} but the surface is {}x{}",
                frame.width, frame.height, surface.width, surface.height
            )));
        }
        // `frame.pixels` is owned here: swapping channels in place avoids a second full-size
        // RGBA -> ARGB copy on every repaint.
        rgba_to_wl_argb8888(&mut frame.pixels);
        if let Err(error) = self.buffers.write(&slot, &frame.pixels) {
            self.buffers.release_acquired(&slot);
            return Err(LockError::Protocol(format!("write shm buffer: {error}")));
        }
        surface.surface.attach(Some(&slot.buffer), 0, 0);
        surface
            .surface
            .damage_buffer(0, 0, surface.width as i32, surface.height as i32);
        surface.surface.commit();
        Ok(true)
    }
}

/// Number of buffers in one shm arena. Two are enough for a steady double-buffered repaint; the
/// third absorbs a compositor that holds the previous frame while the next is painted. The pool
/// never grows past this bound, so a slow compositor defers frames instead of leaking buffers.
const BUFFERS_PER_ARENA: usize = 3;
/// Distinct output geometries kept before an idle arena is recycled. Monitor hotplug can change
/// the configured size repeatedly without growing this cache without limit.
const MAX_BUFFER_ARENAS: usize = 4;

/// A bounded set of recyclable protocol objects. A slot is reserved from `acquire` until the
/// compositor's `release` event matches its token; a reserved slot is never handed out twice or
/// overwritten while the compositor may still read it.
#[derive(Debug)]
struct SlotRing<T> {
    tokens: Vec<T>,
    reserved: Vec<bool>,
    next: usize,
}

impl<T: PartialEq> SlotRing<T> {
    fn new(tokens: Vec<T>) -> Self {
        let len = tokens.len();
        Self {
            tokens,
            reserved: vec![false; len],
            next: 0,
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.tokens.len()
    }

    #[cfg(test)]
    fn is_reserved(&self, index: usize) -> bool {
        self.reserved[index]
    }

    /// Reserves the next free slot. `None` means every slot is still held by the compositor.
    fn acquire(&mut self) -> Option<usize> {
        let len = self.reserved.len();
        if len == 0 || self.reserved.iter().all(|&held| held) {
            return None;
        }
        for step in 0..len {
            let index = (self.next + step) % len;
            if !self.reserved[index] {
                self.reserved[index] = true;
                self.next = (index + 1) % len;
                return Some(index);
            }
        }
        None
    }

    /// Frees the slot whose token matches. Unknown tokens and releases of an already free slot are
    /// ignored. The token is the only identity, so a compliant compositor sends one release per
    /// attach; a duplicate sent after the slot was re-acquired cannot be told apart.
    fn release(&mut self, token: &T) -> bool {
        match self.tokens.iter().position(|held| held == token) {
            Some(index) if self.reserved[index] => {
                self.reserved[index] = false;
                true
            }
            _ => false,
        }
    }

    /// Frees a reserved slot when a write failed before the frame was committed.
    fn release_index(&mut self, index: usize) -> bool {
        if index < self.reserved.len() && self.reserved[index] {
            self.reserved[index] = false;
            true
        } else {
            false
        }
    }

    fn all_free(&self) -> bool {
        self.reserved.iter().all(|&held| !held)
    }
}

/// One private shm file, one pool, and a fixed ring of buffers into disjoint offsets of it.
struct BufferArena {
    width: u32,
    height: u32,
    bytes_per_buffer: usize,
    file: std::fs::File,
    pool: WlShmPool,
    buffers: Vec<WlBuffer>,
    slots: SlotRing<ObjectId>,
}

impl BufferArena {
    /// Releases the protocol objects and the shm mapping. Called only when every slot is free.
    fn destroy(&self) {
        for buffer in &self.buffers {
            buffer.destroy();
        }
        self.pool.destroy();
    }
}

pub(crate) struct AcquiredSlot {
    arena: usize,
    index: usize,
    pub(crate) buffer: WlBuffer,
}

#[derive(Default)]
pub(crate) struct BufferCache {
    arenas: Vec<BufferArena>,
    /// A repaint was skipped because every buffer was busy; a release must retry it.
    deferred: bool,
}

impl BufferCache {
    /// Reserves a buffer for `width` x `height`, reusing an existing arena for that geometry. At
    /// the arena cap only a fully released arena is recycled; if nothing can be freed the frame
    /// is deferred. The cache never grows past `MAX_BUFFER_ARENAS` * `BUFFERS_PER_ARENA`.
    pub(crate) fn acquire<D>(
        &mut self,
        shm: &WlShm,
        qh: &QueueHandle<D>,
        width: u32,
        height: u32,
    ) -> Result<Option<AcquiredSlot>, LockError>
    where
        D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
        let mut arena = self
            .arenas
            .iter()
            .position(|entry| entry.width == width && entry.height == height);
        if arena.is_none() {
            if self.arenas.len() < MAX_BUFFER_ARENAS {
                self.arenas.push(Self::new_arena(shm, qh, width, height)?);
                arena = Some(self.arenas.len() - 1);
            } else if let Some(index) = self.arenas.iter().position(|entry| entry.slots.all_free())
            {
                // Only a fully released arena may be destroyed; its buffers no longer back a
                // committed frame and no late release event can arrive for them.
                // Build the replacement first: if it fails, the old arena stays intact and
                // registered instead of a destroyed one that a later lookup could still match.
                let fresh = Self::new_arena(shm, qh, width, height)?;
                self.arenas[index].destroy();
                self.arenas[index] = fresh;
                arena = Some(index);
            }
        }
        let Some(index) = arena else {
            self.deferred = true;
            return Ok(None);
        };
        let entry = &mut self.arenas[index];
        if let Some(slot) = entry.slots.acquire() {
            return Ok(Some(AcquiredSlot {
                arena: index,
                index: slot,
                buffer: entry.buffers[slot].clone(),
            }));
        }
        self.deferred = true;
        Ok(None)
    }

    fn new_arena<D>(
        shm: &WlShm,
        qh: &QueueHandle<D>,
        width: u32,
        height: u32,
    ) -> Result<BufferArena, LockError>
    where
        D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| LockError::Paint("surface stride overflow".to_string()))?;
        let per_buffer = usize::try_from(stride)
            .ok()
            .and_then(|stride| stride.checked_mul(height as usize))
            .ok_or_else(|| LockError::Paint("surface buffer size overflow".to_string()))?;
        let total = per_buffer
            .checked_mul(BUFFERS_PER_ARENA)
            .ok_or_else(|| LockError::Paint("shm pool size overflow".to_string()))?;
        if stride > i32::MAX as u32 || total > i32::MAX as usize {
            return Err(LockError::Paint("shm pool too large".to_string()));
        }
        let file = shm_file(total).map_err(|error| LockError::Protocol(error.to_string()))?;
        let pool = shm.create_pool(file.as_fd(), total as i32, qh, ());
        let mut buffers = Vec::with_capacity(BUFFERS_PER_ARENA);
        let mut tokens = Vec::with_capacity(BUFFERS_PER_ARENA);
        for index in 0..BUFFERS_PER_ARENA {
            let buffer = pool.create_buffer(
                (index * per_buffer) as i32,
                width as i32,
                height as i32,
                stride as i32,
                // `Argb8888` is little-endian B, G, R, A; `present` converts the painter's RGBA
                // in place. Unlike `Abgr8888`, every compositor must offer this format.
                Format::Argb8888,
                qh,
                (),
            );
            tokens.push(buffer.id());
            buffers.push(buffer);
        }
        Ok(BufferArena {
            width,
            height,
            bytes_per_buffer: per_buffer,
            file,
            pool,
            buffers,
            slots: SlotRing::new(tokens),
        })
    }

    /// Writes converted ARGB8888 bytes into the reserved slot before the surface commits.
    pub(crate) fn write(&mut self, slot: &AcquiredSlot, pixels: &[u8]) -> std::io::Result<()> {
        use std::os::unix::fs::FileExt;
        let arena = &self.arenas[slot.arena];
        if pixels.len() != arena.bytes_per_buffer {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "shm frame size mismatch",
            ));
        }
        let mut offset = (slot.index * arena.bytes_per_buffer) as u64;
        let mut rest = pixels;
        while !rest.is_empty() {
            let written = arena.file.write_at(rest, offset)?;
            if written == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "short shm write",
                ));
            }
            offset += written as u64;
            rest = &rest[written..];
        }
        Ok(())
    }

    pub(crate) fn release_acquired(&mut self, slot: &AcquiredSlot) {
        self.arenas[slot.arena].slots.release_index(slot.index);
    }

    /// Handles `wl_buffer.release`: returns true when a reserved slot became free.
    pub(crate) fn release(&mut self, buffer: &WlBuffer) -> bool {
        let id = buffer.id();
        self.arenas.iter_mut().any(|arena| arena.slots.release(&id))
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

/// Reorders the painter's straight `R, G, B, A` bytes in place into the `B, G, R, A` bytes of
/// `wl_shm` `Argb8888`. Writing them unchanged swaps red and blue on screen. The frame Vec is
/// owned by `present`, so no second full-size copy is needed for the channel swap.
pub(crate) fn rgba_to_wl_argb8888(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

/// A private, unlinked file for one shm buffer.
fn shm_file(len: usize) -> std::io::Result<std::fs::File> {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "flamewm-lock-shm-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.set_len(len as u64)?;
    // Unlink immediately: the descriptor keeps it alive and nothing leaks on a crash.
    let _ = std::fs::remove_file(&path);
    Ok(file)
}

/// Whether a global announced by the registry needs a lock surface of its own. Only an output
/// that appears after the lock was requested, while it is still live, is covered here: outputs
/// present at `lock` time get their surfaces there. Precedent: ext-session-lock-v1 leaves the
/// per-output surface to the client, and Vela's `lock/main.cpp` covers every active output.
pub(crate) fn covers_late_output(interface: &str, lock_requested: bool, finished: bool) -> bool {
    interface == "wl_output" && lock_requested && !finished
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
        // Outputs present at `lock` time were read from the list there. A hotplugged output gets
        // its lock surface here, or it would stay blank with no password prompt.
        let RegistryEvent::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        if !covers_late_output(&interface, state.lock.is_some(), state.finished) {
            return;
        }
        let (Some(compositor), Some(lock)) = (state.compositor.clone(), state.lock.clone()) else {
            return;
        };
        let output = registry.bind::<WlOutput, _, _>(name, version.min(4), qh, ());
        let surface = compositor.create_surface(qh, ());
        let lock_surface = lock.get_lock_surface(&surface, &output, qh, ());
        state.pending.push((surface, lock_surface, output));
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
        qh: &QueueHandle<Self>,
    ) {
        match event {
            LockEvent::Locked => {
                eprintln!("flamewm-lock: session locked; painting lock surfaces");
                // The seat may have advertised its keyboard before the lock confirmed; bind then
                // so no keystroke is lost.
                state.ensure_keyboard(qh);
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
        surface.ack_configure(serial);
        // Find the surface this configure belongs to and paint it.
        let Some(index) = state
            .pending
            .iter()
            .position(|(_, lock_surface, _)| lock_surface == surface)
        else {
            return;
        };
        let (wl_surface, lock_surface, _output) = state.pending.remove(index);
        let configured = ConfiguredSurface {
            surface: wl_surface,
            lock_surface,
            width,
            height,
        };
        if let Err(error) = state.present(&configured, qh) {
            eprintln!("flamewm-lock: {error}");
            state.finished = true;
            return;
        }
        eprintln!(
            "flamewm-lock: presented lock surface {}x{}",
            configured.width, configured.height
        );
        state.configured.push(configured);
    }
}

/// Locks the session and runs the Wayland lock loop until the compositor ends it.
///
/// `frame` produces the pixels for each configured surface; the caller supplies the document.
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
        client.advance_saver(Instant::now());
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
        if let SeatEvent::Capabilities { capabilities } = event {
            let WEnum::Value(capabilities) = capabilities else {
                return;
            };
            if capabilities.contains(wayland_client::protocol::wl_seat::Capability::Pointer)
                && state.pointer.is_none()
            {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            // The seat may advertise a keyboard later than the initial bind.
            if crate::seat::advertises_keyboard(std::slice::from_ref(&capabilities))
                && !state.input.has_keyboard()
            {
                let keyboard = seat.get_keyboard(qh, ());
                state.input.keyboard = Some(keyboard);
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for LockClient {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wayland_client::protocol::wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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
        // Collect the keys first: the handler needs `&mut self` for repaint and submit.
        let mut keys = Vec::new();
        let caps_before = state.input.caps_lock();
        state.input.handle(event, |key| keys.push(key));
        // A Caps Lock toggle changes the status hint, so the next turn must repaint.
        state.dirty |= state.input.caps_lock() != caps_before;
        if keys.is_empty() {
            return;
        }
        for key in keys {
            state.apply_key(key);
        }
    }
}

impl Dispatch<wayland_client::protocol::wl_pointer::WlPointer, ()> for LockClient {
    fn event(
        state: &mut Self,
        _: &wayland_client::protocol::wl_pointer::WlPointer,
        event: wayland_client::protocol::wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_pointer::Event;
        if matches!(
            event,
            Event::Motion { .. } | Event::Button { .. } | Event::Axis { .. }
        ) {
            state.activity(Instant::now());
        }
    }
}

impl LockClient {
    /// Resets the idle clock and restores the password prompt after the saver.
    fn activity(&mut self, now: Instant) -> bool {
        self.last_activity = now;
        if self.saver_next_frame.take().is_some() {
            self.saver_frames.clear();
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

    fn advance_saver(&mut self, now: Instant) {
        if self.saver_next_frame.is_some_and(|next| now >= next) {
            let pixels = self
                .configured
                .iter()
                .map(|s| u64::from(s.width) * u64::from(s.height))
                .sum();
            self.saver_next_frame = Some(now + crate::ribbons::frame_interval(pixels));
            self.dirty = true;
        } else if self.saver_next_frame.is_none()
            && self.saver_deadline().is_some_and(|at| now >= at)
        {
            self.saver_next_frame = Some(now);
            self.dirty = true;
        }
    }

    fn wait_duration(&self, now: Instant) -> Option<Duration> {
        [
            wait_for(self.outcomes.is_some()),
            self.saver_next_frame
                .or_else(|| self.saver_deadline())
                .map(|at| at.saturating_duration_since(now)),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Binds the keyboard once the seat advertises one and it is not bound yet.
    fn ensure_keyboard(&mut self, qh: &QueueHandle<Self>) {
        if self.input.has_keyboard() {
            return;
        }
        if let Some(seat) = self.seat.clone() {
            self.input.keyboard = Some(seat.get_keyboard(qh, ()));
        }
    }

    /// Applies one decoded key: edits the password, submits, or arms a repaint.
    fn apply_key(&mut self, key: crate::state::Key) {
        use crate::state::Effect;
        let now = std::time::Instant::now();
        match self.state.key(key, now) {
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
        let secret = self.state.begin_authentication();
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
                        drop(secret);
                        let _ = tx.send(outcome);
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
            self.state
                .finish(crate::pam::Outcome::Unavailable, std::time::Instant::now());
            self.dirty = true;
        }
    }

    /// Applies a PAM outcome, unlocking when it is the single success path.
    pub(crate) fn poll_outcome(&mut self) {
        let Some(rx) = self.outcomes.as_ref() else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                // The helper died without a verdict: do not stay in `Authenticating` forever.
                crate::pam::record_failure("pam", "PAM worker exited without an outcome");
                eprintln!(
                    "flamewm-lock: PAM worker exited without an outcome; screen stays locked"
                );
                crate::pam::Outcome::Unavailable
            }
        };
        self.outcomes = None;
        // Dropping the reader leaves the poll with no auth fd, so an idle prompt has no fast wake.
        self.outcome_wake = None;
        match outcome {
            crate::pam::Outcome::Unlocked => eprintln!("flamewm-lock: unlocked"),
            crate::pam::Outcome::Denied => eprintln!("flamewm-lock: authentication denied"),
            crate::pam::Outcome::Unavailable => {
                eprintln!("flamewm-lock: authentication unavailable");
            }
        }
        // The status line is painted from the state; without this repaint the screen would keep
        // showing "Authenticating…" after a backend failure.
        self.dirty = true;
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
        let surfaces = std::mem::take(&mut self.configured);
        for surface in &surfaces {
            if let Err(error) = self.present(surface, qh) {
                eprintln!("flamewm-lock: {error}");
            }
        }
        for surface in surfaces {
            self.configured.push(surface);
        }
        // Skipping a frame is not a paint: keep the dirty flag so a release retries it.
        if self.buffers.deferred {
            self.dirty = true;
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
    fn painter_rgba_bytes_become_wayland_argb8888_bytes() {
        let mut rgba = [10_u8, 20, 30, 255, 1, 2, 3, 4];
        super::rgba_to_wl_argb8888(&mut rgba);
        assert_eq!(rgba, [30, 20, 10, 255, 3, 2, 1, 4]);
    }

    #[test]
    fn the_slot_ring_never_hands_out_a_busy_buffer() {
        let mut ring = super::SlotRing::new([10_u32, 11, 12].to_vec());
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.acquire(), Some(0));
        assert_eq!(ring.acquire(), Some(1));
        assert_eq!(ring.acquire(), Some(2));
        assert_eq!(
            ring.acquire(),
            None,
            "a bounded ring cannot grow while the compositor holds every buffer"
        );
        assert_eq!(ring.len(), 3, "the bound holds across failed acquisitions");
        assert!(!ring.release(&99), "an unknown release is ignored");
        assert!(ring.release(&11), "release matches the protocol token");
        assert_eq!(ring.acquire(), Some(1), "the released slot is reused");
        assert!(ring.release(&11));
        assert!(
            !ring.release(&11),
            "a release of an already free slot is ignored"
        );
        assert!(!ring.is_reserved(1));
    }

    #[test]
    fn only_a_fully_released_arena_can_be_recycled() {
        let mut ring = super::SlotRing::new([1_u32, 2].to_vec());
        assert!(ring.all_free());
        let first = ring.acquire().expect("first slot");
        let second = ring.acquire().expect("second slot");
        assert!(!ring.all_free());
        assert!(ring.release_index(first));
        assert!(!ring.all_free(), "one free slot among reserved is not idle");
        assert!(!ring.release_index(first), "freeing twice has no effect");
        assert!(ring.release_index(second));
        assert!(ring.all_free());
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
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        tx.send(crate::pam::Outcome::Unlocked).expect("send");
        client.poll_outcome();
        assert!(client.unlock, "an unlocked outcome must release the lock");
    }

    #[test]
    fn a_denied_outcome_keeps_the_session_locked() {
        // The single most important invariant: a wrong password never unlocks.
        let mut client = client();
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        tx.send(crate::pam::Outcome::Denied).expect("send");
        client.poll_outcome();
        assert!(!client.unlock, "a denial must leave the session locked");
        assert_eq!(client.state.status(), Status::Failed);
    }

    #[test]
    fn an_unavailable_outcome_keeps_the_session_locked() {
        let mut client = client();
        let (tx, rx) = std::sync::mpsc::channel();
        client.outcomes = Some(rx);
        tx.send(crate::pam::Outcome::Unavailable).expect("send");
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
}
