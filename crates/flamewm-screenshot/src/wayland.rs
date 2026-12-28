//! Full-output capture through `zwlr-screencopy-unstable-v1` on a native Wayland session.
//!
//! The X11 path reads the `XWayland` root, which never holds native Wayland windows. When the
//! compositor advertises the screencopy global, full-output captures use it instead. Pixels travel
//! through a `wl_shm` pool backed by an unlinked temporary file: the client writes nothing, reads
//! the file after `ready`, so no `unsafe` mapping is needed.

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileExt, FileTypeExt, OpenOptionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, Format, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::{
    self, ZxdgOutputManagerV1,
};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::{
    self, ZwlrScreencopyManagerV1,
};

use crate::capture::{Image, Rect};
use crate::outputs::{self, Grid, Output};

/// Longest wait for one setup or refresh roundtrip. A compositor that stops answering fails the
/// capture after this long instead of hanging it.
const ROUNDTRIP_DEADLINE: Duration = Duration::from_secs(5);

/// A screencopy attempt that reached the compositor and did not produce pixels. `Ok(None)` from
/// the capture functions is the separate "protocol not available" case and is never an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreencopyError {
    /// The compositor refused the copy (frame `failed` event). Under a session lock this is the
    /// expected answer, so it must never be replaced by a weaker capture source.
    Refused(String),
    /// The protocol exists but the capture broke part way (dispatch, buffer, read, session reuse).
    Failed(String),
}

impl std::fmt::Display for ScreencopyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(reason) | Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl From<ScreencopyError> for String {
    fn from(error: ScreencopyError) -> Self {
        error.to_string()
    }
}

/// What a capture chain may do after one screencopy attempt.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision<T> {
    /// Screencopy produced pixels; use them.
    Captured(T),
    /// Screencopy is not available on this session (no Wayland display, no protocol, no output).
    /// The X11 root is the documented fallback for that case only.
    Fallback,
    /// Screencopy exists but refused or broke. Every X11 root read would show `XWayland` windows
    /// the compositor is hiding (for example while locked), so the chain must stop here.
    Refuse(ScreencopyError),
}

/// Fail-closed policy for one screencopy result. Only the absence of the protocol may fall back to
/// X11; any error from a reachable compositor refuses, so no caller can substitute the root.
#[must_use]
pub fn decide<T>(result: Result<Option<T>, ScreencopyError>) -> Decision<T> {
    match result {
        Ok(Some(image)) => Decision::Captured(image),
        Ok(None) => Decision::Fallback,
        Err(error) => Decision::Refuse(error),
    }
}

/// Bytes per pixel of `Xrgb8888` / `Argb8888`.
const BPP: usize = 4;

/// Converts the compositor's `Xrgb8888` rows (stride `width * 4`, memory order B, G, R, X) into
/// RGBA in the same buffer. `y_invert` reverses row order, as the protocol flag requires. `false`
/// when the byte count does not match the geometry, leaving the buffer untouched. Running in place
/// keeps one full-size frame buffer alive per capture instead of two.
#[must_use]
pub fn xrgb_to_rgba_in_place(raw: &mut [u8], width: u32, height: u32, y_invert: bool) -> bool {
    let row = width as usize * BPP;
    let Some(total) = row.checked_mul(height as usize) else {
        return false;
    };
    if raw.len() != total {
        return false;
    }
    if row == 0 || height == 0 {
        return true;
    }
    if y_invert {
        let last = height as usize - 1;
        for (index, opposite) in (0..height as usize / 2).map(|index| (index, last - index)) {
            for offset in 0..row {
                raw.swap(index * row + offset, opposite * row + offset);
            }
        }
    }
    for pixel in raw.as_chunks_mut::<BPP>().0.iter_mut() {
        pixel.swap(0, 2);
        pixel[3] = 0xff;
    }
    true
}

/// [`xrgb_to_rgba_in_place`] for callers that hold the bytes behind a borrow, as the tests do.
#[cfg(test)]
#[must_use]
fn xrgb_to_rgba(src: &[u8], width: u32, height: u32, y_invert: bool) -> Option<Vec<u8>> {
    let mut out = src.to_vec();
    xrgb_to_rgba_in_place(&mut out, width, height, y_invert).then_some(out)
}

/// What the compositor has reported about one bound `wl_output`, filled in by its events.
struct OutputState {
    id: ObjectId,
    /// Logical position: `wl_output.geometry`, then `zxdg_output_v1.logical_position` when sent.
    x: i32,
    y: i32,
    /// Physical size of the current mode, from `wl_output.mode`; `(0, 0)` until reported.
    mode: (u32, u32),
    /// Integer scale from `wl_output.scale`; 1 until reported. A fractional scale rounds up here,
    /// so it does not give the logical size: that comes from `logical`.
    scale: u32,
    /// Logical size from `zxdg_output_v1.logical_size`; `None` without an xdg-output manager.
    logical: Option<(u32, u32)>,
}

impl OutputState {
    fn new(id: ObjectId) -> Self {
        Self {
            id,
            x: 0,
            y: 0,
            mode: (0, 0),
            scale: 1,
            logical: None,
        }
    }
}

/// What the compositor announced and reported for one frame.
#[derive(Default)]
struct Frame {
    /// Width, height, stride and the announced `wl_shm` format. The buffer must be created with
    /// exactly this format: the compositor rejects a copy into a buffer whose format differs.
    format: Option<(u32, u32, u32, Format)>,
    buffer_seen: bool,
    buffer_done: bool,
    y_invert: bool,
    ready: bool,
    failed: bool,
    /// The cached `wl_buffer` this frame's copy writes into, until its `ready` or `failed`.
    buffer: Option<ObjectId>,
}

/// Releases the buffer of a copy that has ended: `ready` or `failed` is the only reliable end of
/// use, because screencopy never promises a `wl_buffer.release`.
fn release_buffer(busy: &mut Vec<ObjectId>, buffer: Option<ObjectId>) {
    if let Some(buffer) = buffer {
        busy.retain(|held| *held != buffer);
    }
}

/// Dispatch target for the connection: the copies in flight, the buffers they write into, and
/// whether the connection is still usable. A frame's events are applied only while it is listed,
/// so events queued for a finished capture cannot leak into a later one.
#[derive(Default)]
struct Client {
    /// Advertised globals as `(name, interface, version)`, filled by the registry's `global` events.
    globals: Vec<(u32, String, u32)>,
    /// In-flight copies, keyed by the id of the frame object whose events they receive.
    frames: Vec<(ObjectId, Frame)>,
    available: bool,
    /// Cached `wl_buffer`s a copy has been issued into and has not finished with.
    busy_buffers: Vec<ObjectId>,
    /// Refresh of the first output's `current` mode, in millihertz, as its `wl_output.mode` with the
    /// current flag reported it. `None` until such an event arrives.
    output_refresh_millihz: Option<i32>,
    /// Every bound output, in the same order as `Screencopy::outputs`.
    outputs: Vec<OutputState>,
}

/// Geometry and format a cached shm slot was created for. A slot is reused only on an exact match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SlotKey {
    width: u32,
    height: u32,
    stride: u32,
    format: Format,
    len: usize,
}

/// The shm file and `wl_buffer` kept across captures of one session. The pool is destroyed at
/// creation: a `wl_buffer` stays valid after its pool is destroyed.
struct ShmSlot {
    key: SlotKey,
    file: File,
    buffer: WlBuffer,
}

/// Destroys the cached `wl_buffer` (if any) and forgets its busy state. The file closes on drop.
fn retire(slot: &mut Option<ShmSlot>, client: &mut Client) {
    if let Some(old) = slot.take() {
        let id = old.buffer.id();
        client.busy_buffers.retain(|busy| *busy != id);
        old.buffer.destroy();
    }
}

/// One output whose copy reached `ready`: its index, the geometry its shm frame was written with,
/// and the row order the compositor reported.
struct Landed {
    index: usize,
    size: (u32, u32, usize),
    y_invert: bool,
}

impl Client {
    /// A newly connected session is usable until a protocol error invalidates it.
    fn connected() -> Self {
        Self {
            available: true,
            ..Self::default()
        }
    }

    /// Registers `id` as an in-flight copy; returns `false` when the session was invalidated.
    fn begin_capture(&mut self, id: ObjectId) -> bool {
        if !self.available {
            return false;
        }
        self.frames.push((id, Frame::default()));
        true
    }

    /// Forgets a finished copy, so its late events are ignored.
    fn finish_capture(&mut self, id: &ObjectId) {
        self.frames.retain(|(known, _)| known != id);
    }

    fn frame(&self, id: &ObjectId) -> Option<&Frame> {
        self.frames
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, frame)| frame)
    }

    fn frame_mut(&mut self, id: &ObjectId) -> Option<&mut Frame> {
        self.frames
            .iter_mut()
            .find(|(known, _)| known == id)
            .map(|(_, frame)| frame)
    }

    fn invalidate(&mut self) {
        self.available = false;
        self.frames.clear();
    }
}

/// One Wayland connection, global list and bound screencopy objects, reused across captures.
///
/// Dropping this value releases the proxies and the connection. A dispatch error or invalid
/// roundtrip clears its protocol state; later `capture` calls return `Err` (never a silent X11
/// fallback). Call `connect` again to recover after a compositor restart.
pub struct Screencopy {
    /// Ask the compositor to draw the pointer into frames. Recording keeps it; stills follow `--cursor`.
    draw_cursor: bool,
    _conn: Connection,
    /// The registry the globals were bound from, kept for the life of the session.
    _registry: WlRegistry,
    queue: EventQueue<Client>,
    qh: QueueHandle<Client>,
    client: Client,
    manager: ZwlrScreencopyManagerV1,
    /// Every advertised output, in registry order; the index addresses one of them in `capture_*`.
    outputs: Vec<WlOutput>,
    shm: WlShm,
    /// Recycled RGBA buffer for region captures, handed back through [`Screencopy::recycle`].
    spare: Vec<u8>,
    /// Scratch bands for region reads of narrow regions; see [`REGION_BAND_BYTES`].
    band: Vec<u8>,
    /// Per output, the shm file and buffer reused by every capture whose geometry matches. Indexed
    /// like `outputs`, so several outputs can be in flight at once without sharing a buffer.
    slots: Vec<Option<ShmSlot>>,
}

impl Drop for Screencopy {
    fn drop(&mut self) {
        self.retire_all();
    }
}

/// True when `WAYLAND_DISPLAY` names a socket that is not there (`WAYLAND_SOCKET` is not a name).
fn wayland_socket_missing_from_env() -> bool {
    let Some(name) = std::env::var_os("WAYLAND_DISPLAY") else {
        return false;
    };
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");
    wayland_socket_missing(Path::new(&name), runtime_dir.as_deref().map(Path::new))
}

/// Whether the environment names a Wayland connection directly (`WAYLAND_DISPLAY` or
/// `WAYLAND_SOCKET`). A stale socket is resolved by the capture connection path.
pub(crate) fn native_configured() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("WAYLAND_SOCKET").is_some()
}

/// Whether a screencopy connection is configured: a native one, or the compositor's hinted socket.
pub(crate) fn configured() -> bool {
    native_configured() || hinted_socket_from_env().is_some()
}

/// The compositor's socket named by `FLAMEWM_WAYLAND_DISPLAY`, when that socket is live. The
/// compositor sets it for children on `XWayland`, which have no `WAYLAND_DISPLAY`. A stale name, a
/// missing socket or a non-socket file yields `None`, so an X11 session never reaches this path.
fn hinted_socket(hint: Option<&OsStr>, runtime_dir: Option<&OsStr>) -> Option<PathBuf> {
    let name = Path::new(hint?);
    if name.as_os_str().is_empty() {
        return None;
    }
    let path = match runtime_dir.map(Path::new).filter(|dir| dir.is_absolute()) {
        // `join` keeps an absolute `name` as it is.
        Some(dir) => dir.join(name),
        None if name.is_absolute() => name.to_path_buf(),
        None => return None,
    };
    let metadata = std::fs::metadata(&path).ok()?;
    metadata.file_type().is_socket().then_some(path)
}

fn hinted_socket_from_env() -> Option<PathBuf> {
    hinted_socket(
        std::env::var_os(flamewm_session_core::WAYLAND_SOCKET_HINT_ENV).as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
    )
}

/// Opens the Wayland connection the environment names, shared by the capture and the Region
/// overlay. `WAYLAND_DISPLAY` or `WAYLAND_SOCKET` wins; without either, a live compositor socket
/// from `FLAMEWM_WAYLAND_DISPLAY` is used. `Ok(None)` means no live compositor, so X11 captures.
pub(crate) fn connect_display() -> Result<Option<Connection>, String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("WAYLAND_SOCKET").is_some()
    {
        return match Connection::connect_to_env() {
            Ok(conn) => Ok(Some(conn)),
            // An X11 session can inherit a WAYLAND_DISPLAY whose socket no compositor serves. Nothing
            // is hidden behind a compositor that is not running, so the X11 path takes the capture.
            // A socket that exists but refuses the connection stays an error.
            Err(_) if wayland_socket_missing_from_env() => {
                eprintln!("flamewm-screenshot: WAYLAND_DISPLAY has no socket; capturing on X11");
                Ok(None)
            }
            Err(e) => Err(format!("wayland connection: {e}")),
        };
    }
    let Some(path) = hinted_socket_from_env() else {
        return Ok(None);
    };
    match UnixStream::connect(&path) {
        Ok(stream) => Connection::from_socket(stream)
            .map(Some)
            .map_err(|e| format!("wayland connection: {e}")),
        // A leftover socket file that no compositor serves must not hide the X11 root.
        Err(error) => {
            eprintln!(
                "flamewm-screenshot: {} refused ({error}); capturing on X11",
                path.display()
            );
            Ok(None)
        }
    }
}

/// A relative socket name lives in the runtime directory; without one only an absolute name can
/// exist.
fn wayland_socket_missing(name: &Path, runtime_dir: Option<&Path>) -> bool {
    let path = match runtime_dir {
        // `join` keeps an absolute `name` as it is.
        Some(dir) => dir.join(name),
        None if name.is_absolute() => name.to_path_buf(),
        None => return true,
    };
    !path.exists()
}

impl Screencopy {
    /// Connects once, binds the screencopy manager and every output once, and learns their layout.
    ///
    /// `Ok(None)` means no configured Wayland connection, shm, screencopy or output global.
    /// Connection, registry and bind errors do not permit reading the X11 root. Each setup roundtrip
    /// is bounded by [`ROUNDTRIP_DEADLINE`]; a compositor that stops answering is an error.
    pub fn connect() -> Result<Option<Self>, String> {
        if !configured() {
            return Ok(None);
        }
        let Some(conn) = connect_display()? else {
            return Ok(None);
        };
        let mut queue: EventQueue<Client> = conn.new_event_queue();
        let qh = queue.handle();
        let mut client = Client::connected();
        // The globals arrive as `global` events after the request; the roundtrip delivers them.
        let registry = conn.display().get_registry(&qh, ());
        roundtrip_until(&mut queue, &mut client, &conn)
            .map_err(|e| format!("wayland registry: {e}"))?;
        let Some(manager) =
            bind_optional::<ZwlrScreencopyManagerV1>(&registry, &client, &qh, 1..=3)?
        else {
            return Ok(None);
        };
        let xdg = bind_optional::<ZxdgOutputManagerV1>(&registry, &client, &qh, 1..=3)?;
        let outputs = bind_outputs(&registry, &qh, &mut client, xdg.as_ref());
        if outputs.is_empty() {
            return Ok(None);
        }
        // One roundtrip delivers the geometry, mode and scale events sent after each bind.
        roundtrip_until(&mut queue, &mut client, &conn)
            .map_err(|e| format!("wayland outputs: {e}"))?;
        let shm: WlShm = match bind_optional(&registry, &client, &qh, 1..=1) {
            Ok(Some(shm)) => shm,
            Ok(None) => {
                eprintln!("flamewm-screenshot: wl_shm unavailable; falling back");
                return Ok(None);
            }
            Err(error) => {
                eprintln!("flamewm-screenshot: wl_shm unavailable ({error}); falling back");
                return Ok(None);
            }
        };
        let slots = outputs.iter().map(|_| None).collect();
        Ok(Some(Self {
            draw_cursor: true,
            _conn: conn,
            _registry: registry,
            queue,
            qh,
            client,
            manager,
            outputs,
            shm,
            spare: Vec::new(),
            band: Vec::new(),
            slots,
        }))
    }

    /// Every bound output in registry order, with its logical rectangle and physical mode. An output
    /// whose mode has not arrived has an empty rectangle, which the callers skip.
    #[must_use]
    pub fn layout(&self) -> Vec<Output> {
        self.client
            .outputs
            .iter()
            .map(|state| {
                // Unknown logical size: an empty rectangle, skipped by the canvas and the hit tests.
                let (w, h) =
                    outputs::logical_size(state.logical, state.mode, state.scale).unwrap_or((0, 0));
                Output {
                    rect: Rect {
                        x: state.x,
                        y: state.y,
                        w,
                        h,
                    },
                    px: state.mode,
                }
            })
            .collect()
    }

    /// Refresh of the captured output in millihertz. One roundtrip delivers the `wl_output.mode`
    /// events queued after the bind. `None` when the compositor sent no current mode.
    fn refresh_millihz(&mut self) -> Option<i32> {
        roundtrip_until(&mut self.queue, &mut self.client, &self._conn).ok()?;
        self.client
            .output_refresh_millihz
            .filter(|millihz| *millihz > 0)
    }

    /// Every bound output in one capture each, issued together and joined into a canvas as each one
    /// is read back. A single output is returned as its own frame. `Ok(None)` when no output has a
    /// mode yet.
    fn capture_all(&mut self) -> Result<Option<Captured>, ScreencopyError> {
        let layout = self.layout();
        // A mode without a logical size (no xdg-output, fractional scale) cannot be placed on the
        // canvas, and an X11 root read would show hidden windows. Fail rather than guess its size.
        if lacks_logical_size(&layout) {
            return Err(unplaced_output());
        }
        let Some(canvas) = outputs::canvas(&layout) else {
            return Ok(None);
        };
        let indices: Vec<usize> = layout
            .iter()
            .enumerate()
            .filter(|(_, output)| !output.is_empty())
            .map(|(index, _)| index)
            .collect();
        let mut joiner = if indices.len() > 1 {
            Some(outputs::Joiner::new(canvas).ok_or_else(oversized_frame)?)
        } else {
            None
        };
        let Some(copied) = self.copy_outputs(&indices, &AtomicBool::new(false))? else {
            return Ok(None);
        };
        let mut single = None;
        for part in copied {
            let image = match self.read_landed(&part) {
                Ok(image) => image,
                Err(error) => return Err(self.invalidate_with(error)),
            };
            // The shm frame is no longer needed once its pixels are in memory.
            retire(&mut self.slots[part.index], &mut self.client);
            let grid = Grid {
                rect: layout[part.index].rect,
                px: (image.width, image.height),
            };
            match joiner.as_mut() {
                Some(joiner) => {
                    joiner.push(grid, &image);
                    self.recycle(image);
                }
                None => single = Some(Captured { grid, image }),
            }
        }
        if let Some(captured) = single {
            return Ok(Some(captured));
        }
        Ok(joiner.map(|joiner| Captured {
            grid: canvas,
            image: joiner.finish(),
        }))
    }

    /// Requests a copy of every output in `indices` before waiting for any of them, so the
    /// compositor fills them in parallel. `Ok(None)` when `stop` ends the wait; `Err` clears the
    /// session. Each copy is left in its output's cached shm buffer, ready to be read.
    fn copy_outputs(
        &mut self,
        indices: &[usize],
        stop: &AtomicBool,
    ) -> Result<Option<Vec<Landed>>, ScreencopyError> {
        if !self.client.available {
            return Err(invalidated());
        }
        let mut frames = Vec::with_capacity(indices.len());
        let outcome = self.run_copies(indices, stop, &mut frames);
        for frame in frames {
            let id = frame.id();
            frame.destroy();
            self.client.finish_capture(&id);
        }
        match outcome {
            Ok(landed) => Ok(landed),
            Err(error) => Err(self.invalidate_with(error)),
        }
    }

    fn run_copies(
        &mut self,
        indices: &[usize],
        stop: &AtomicBool,
        frames: &mut Vec<ZwlrScreencopyFrameV1>,
    ) -> Result<Option<Vec<Landed>>, ScreencopyError> {
        for &index in indices {
            let Some(output) = self.outputs.get(index) else {
                return Err(ScreencopyError::Failed("no such output".into()));
            };
            let frame =
                self.manager
                    .capture_output(i32::from(self.draw_cursor), output, &self.qh, ());
            let id = frame.id();
            frames.push(frame);
            if !self.client.begin_capture(id) {
                return Err(invalidated());
            }
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        // A copy must target a buffer of the format its frame announced, so every format is awaited
        // before the first copy is issued.
        for frame in frames.iter() {
            if !self.await_format(frame, stop, deadline)? {
                return Ok(None);
            }
        }
        let mut landed = Vec::with_capacity(indices.len());
        for (&index, frame) in indices.iter().zip(frames.iter()) {
            let size = self.issue_copy(index, frame)?;
            landed.push(Landed {
                index,
                size,
                y_invert: false,
            });
        }
        for frame in frames.iter() {
            if !self.await_ready(&frame.id(), stop, deadline)? {
                return Ok(None);
            }
        }
        if stop.load(Ordering::Relaxed) {
            return Ok(None);
        }
        for (part, frame) in landed.iter_mut().zip(frames.iter()) {
            part.y_invert = self
                .client
                .frame(&frame.id())
                .is_some_and(|state| state.y_invert);
        }
        Ok(Some(landed))
    }

    /// Dispatches until the compositor has announced a usable buffer format for `frame`. `Ok(false)`
    /// when `stop` ends the wait first.
    fn await_format(
        &mut self,
        frame: &ZwlrScreencopyFrameV1,
        stop: &AtomicBool,
        deadline: Instant,
    ) -> Result<bool, ScreencopyError> {
        let id = frame.id();
        loop {
            let Some(state) = self.client.frame(&id) else {
                return Err(ScreencopyError::Failed("screencopy frame lost".into()));
            };
            if state.failed {
                return Err(ScreencopyError::Refused(
                    "compositor refused the capture".into(),
                ));
            }
            // Every announced format was unusable. Report once instead of spinning forever. On v3+
            // wait for buffer_done so a multi-format offer cannot fail on its first, unusable entry;
            // v1/v2 send exactly one buffer event and never send buffer_done.
            if state.format.is_none()
                && (state.buffer_done || (frame.version() < 3 && state.buffer_seen))
            {
                return Err(ScreencopyError::Failed(
                    "unsupported compositor buffer format".into(),
                ));
            }
            if state.format.is_some() && (state.buffer_done || frame.version() < 3) {
                return Ok(true);
            }
            if !dispatch_until(&mut self.queue, &mut self.client, stop, deadline)? {
                return Ok(false);
            }
        }
    }

    /// Points the copy of `frame` at output `index`'s cached shm buffer, created or replaced for the
    /// announced format. Returns the frame's size and byte length.
    fn issue_copy(
        &mut self,
        index: usize,
        frame: &ZwlrScreencopyFrameV1,
    ) -> Result<(u32, u32, usize), ScreencopyError> {
        let id = frame.id();
        let Some((width, height, stride, format)) = self.client.frame(&id).and_then(|s| s.format)
        else {
            return Err(ScreencopyError::Failed("no buffer announced".into()));
        };
        let len = frame_len(width, height, stride)?;
        let key = SlotKey {
            width,
            height,
            stride,
            format,
            len,
        };
        // The compositor rewrites every byte of the frame on each copy, so a matching slot needs no
        // clearing. It is reused only when the compositor has released its buffer; otherwise it is
        // replaced, which costs the old allocation but never shows stale pixels.
        let reusable = self.slots[index].as_ref().is_some_and(|cached| {
            cached.key == key && !self.client.busy_buffers.contains(&cached.buffer.id())
        });
        if !reusable {
            retire(&mut self.slots[index], &mut self.client);
            let file = temp_file(len as u64).map_err(ScreencopyError::Failed)?;
            let pool: WlShmPool = self.shm.create_pool(file.as_fd(), len as i32, &self.qh, ());
            let buffer: WlBuffer = pool.create_buffer(
                0,
                width as i32,
                height as i32,
                stride as i32,
                format,
                &self.qh,
                (),
            );
            pool.destroy();
            self.slots[index] = Some(ShmSlot { key, file, buffer });
        }
        let Some(cached) = self.slots[index].as_ref() else {
            return Err(ScreencopyError::Failed("shm slot missing".into()));
        };
        let buffer_id = cached.buffer.id();
        self.client.busy_buffers.push(buffer_id.clone());
        if let Some(state) = self.client.frame_mut(&id) {
            state.buffer = Some(buffer_id);
        }
        frame.copy(&cached.buffer);
        Ok((width, height, len))
    }

    /// Dispatches until the copy of `id` is ready. `Ok(false)` when `stop` ends the wait first.
    fn await_ready(
        &mut self,
        id: &ObjectId,
        stop: &AtomicBool,
        deadline: Instant,
    ) -> Result<bool, ScreencopyError> {
        loop {
            match self.client.frame(id) {
                Some(state) if state.failed => {
                    return Err(ScreencopyError::Refused(
                        "compositor failed the copy".into(),
                    ));
                }
                Some(state) if state.ready => return Ok(true),
                Some(_) => {}
                None => return Err(ScreencopyError::Failed("screencopy frame lost".into())),
            }
            if !dispatch_until(&mut self.queue, &mut self.client, stop, deadline)? {
                return Ok(false);
            }
        }
    }

    /// Reads one copied output out of its shm slot as RGBA, reusing the spare allocation.
    fn read_landed(&mut self, part: &Landed) -> Result<Image, ScreencopyError> {
        let Some(slot) = self.slots[part.index].as_ref() else {
            return Err(ScreencopyError::Failed("shm slot missing".into()));
        };
        let (width, height, len) = part.size;
        let mut raw = std::mem::take(&mut self.spare);
        raw.resize(len, 0);
        slot.file
            .read_exact_at(&mut raw, 0)
            .map_err(|e| ScreencopyError::Failed(format!("read capture: {e}")))?;
        if !xrgb_to_rgba_in_place(&mut raw, width, height, part.y_invert) {
            return Err(ScreencopyError::Failed("capture size mismatch".into()));
        }
        Ok(Image {
            width,
            height,
            rgba: raw,
            captured_at: Instant::now(),
        })
    }

    /// Destroys every cached shm buffer and frees the region band scratch. Called when the session is
    /// dropped or invalidated, and before an overlay opens on the same connection.
    fn retire_all(&mut self) {
        for slot in &mut self.slots {
            retire(slot, &mut self.client);
        }
        self.band = Vec::new();
    }

    /// Clears the session after a broken capture: the error is returned, and later calls report the
    /// session as invalidated instead of reusing state the compositor may still be writing into.
    fn invalidate_with(&mut self, error: ScreencopyError) -> ScreencopyError {
        self.client.invalidate();
        self.retire_all();
        eprintln!("flamewm-screenshot: screencopy failed ({error}); clearing session");
        error
    }

    /// Captures output `index` as one frame, cancellable through `stop`.
    pub fn capture_output_until(
        &mut self,
        index: usize,
        stop: &AtomicBool,
    ) -> Result<Option<Image>, ScreencopyError> {
        // The spare travels through the readback closure, which `receive` may
        // drop uncalled (cancellation) or an error arm may short-circuit.
        // Cancellation keeps the session usable, so the buffer must survive
        // it; hold it in a cell the closure can hand back into, and restore
        // whatever was not consumed into the returned image afterwards.
        // Restoring on an invalidating `Err` is harmless: that session never
        // captures again, but the allocation is not dropped early either.
        let spare = std::cell::RefCell::new(std::mem::take(&mut self.spare));
        let result = self.capture_with(stop, index, |file, (width, height, len), y_invert| {
            // Every byte is overwritten by the read below, so only the length
            // change needs work: a recycled buffer is reused without a fresh
            // full-frame allocation or zero fill.
            let mut raw = std::mem::take(&mut *spare.borrow_mut());
            raw.resize(len, 0);
            if let Err(e) = file.read_exact_at(&mut raw, 0) {
                *spare.borrow_mut() = raw;
                return Err(ScreencopyError::Failed(format!("read capture: {e}")));
            }
            if !xrgb_to_rgba_in_place(&mut raw, width, height, y_invert) {
                *spare.borrow_mut() = raw;
                return Err(ScreencopyError::Failed("capture size mismatch".into()));
            }
            Ok(Image {
                width,
                height,
                rgba: raw,
                captured_at: Instant::now(),
            })
        });
        keep_larger(&mut self.spare, spare.into_inner());
        result
    }

    /// Captures only `rect` (pixels of output `index`) of a frame whose size must equal `expected`.
    ///
    /// The compositor still fills the whole shm frame, but only the selected rows are read back,
    /// into a buffer recycled through [`Screencopy::recycle`]. The outer `Err` is a broken session;
    /// the inner `Err` is a geometry or region mismatch that leaves the session usable, as the
    /// full-frame path plus `crop` reported it.
    pub fn capture_region_until(
        &mut self,
        stop: &AtomicBool,
        index: usize,
        rect: Rect,
        expected: (u32, u32),
    ) -> Result<Option<Result<Image, String>>, ScreencopyError> {
        // As in `capture_output_until`: a cancellation, or the geometry/region
        // mismatches below, return without consuming the spare while leaving
        // the session usable, so keep it in a cell and restore the unconsumed
        // buffer afterwards instead of dropping it with the closure.
        let spare = std::cell::RefCell::new(std::mem::take(&mut self.spare));
        let band = std::cell::RefCell::new(std::mem::take(&mut self.band));
        let result = self.capture_with(stop, index, |file, (width, height, _), y_invert| {
            if (width, height) != expected {
                return Ok(Err(
                    "screencopy output geometry changed during recording".into()
                ));
            }
            if !region_within((width, height), rect) {
                return Ok(Err(
                    "recording region is outside the screencopy output".into()
                ));
            }
            let mut scratch = std::mem::take(&mut *band.borrow_mut());
            let read = read_region_with(
                |dst, offset| {
                    file.read_exact_at(dst, offset)
                        .map_err(|e| ScreencopyError::Failed(format!("read capture: {e}")))
                },
                (width, height),
                rect,
                std::mem::take(&mut *spare.borrow_mut()),
                y_invert,
                &mut scratch,
            );
            *band.borrow_mut() = scratch;
            read.map(Ok)
        });
        keep_larger(&mut self.spare, spare.into_inner());
        self.band = band.into_inner();
        result
    }

    /// Captures the part of `canvas.rect` that each of `touched` shows, and joins the parts into
    /// one frame of `canvas.px`. Pixels no output covers stay black. `Ok(None)` when `stop` ends
    /// the capture.
    ///
    /// Every touched output is requested before any is awaited, so the compositor fills them in
    /// parallel, as the desktop capture does. Each output must appear at most once in `touched`.
    pub fn capture_joined_until(
        &mut self,
        stop: &AtomicBool,
        canvas: Grid,
        touched: &[(usize, Grid)],
    ) -> Result<Option<Image>, ScreencopyError> {
        // Per output that the canvas shows: the part of the canvas it covers, the rect to read in
        // its frame, and the frame size its layout reports. Order matches the copies below.
        let mut indices = Vec::with_capacity(touched.len());
        let mut wanted = Vec::with_capacity(touched.len());
        for &(index, output) in touched {
            let Some((share, px)) = outputs::part_of(output, canvas.rect) else {
                continue;
            };
            indices.push(index);
            wanted.push((share, px, output.px));
        }
        let Some(copied) = self.copy_outputs(&indices, stop)? else {
            return Ok(None);
        };
        // Checked before any buffer is taken, so an early return leaves the cached buffers untouched.
        for (part, &(_, px, expected)) in copied.iter().zip(&wanted) {
            if part.size.0 != expected.0 || part.size.1 != expected.1 {
                return Err(ScreencopyError::Failed(
                    "screencopy output geometry changed during recording".into(),
                ));
            }
            if !region_within(expected, px) {
                return Err(ScreencopyError::Failed(
                    "recording region is outside the screencopy output".into(),
                ));
            }
        }
        let mut spare = std::mem::take(&mut self.spare);
        let mut band = std::mem::take(&mut self.band);
        let mut parts = Vec::with_capacity(copied.len());
        let mut read_error = None;
        for (part, &(share, px, _)) in copied.iter().zip(&wanted) {
            let Some(slot) = self.slots[part.index].as_ref() else {
                read_error = Some(ScreencopyError::Failed("shm slot missing".into()));
                break;
            };
            let (width, height, _) = part.size;
            let read = read_region_with(
                |dst, offset| {
                    slot.file
                        .read_exact_at(dst, offset)
                        .map_err(|e| ScreencopyError::Failed(format!("read capture: {e}")))
                },
                (width, height),
                px,
                std::mem::take(&mut spare),
                part.y_invert,
                &mut band,
            );
            match read {
                Ok(image) => parts.push((
                    Grid {
                        rect: share,
                        px: (image.width, image.height),
                    },
                    image,
                )),
                Err(error) => {
                    read_error = Some(error);
                    break;
                }
            }
        }
        keep_larger(&mut self.spare, spare);
        self.band = band;
        if let Some(error) = read_error {
            return Err(self.invalidate_with(error));
        }
        let joined = outputs::compose(canvas, &parts);
        for (_, image) in parts {
            self.recycle(image);
        }
        joined.map(Some).ok_or_else(oversized_frame)
    }

    /// Hands back a frame's RGBA buffer once its pixels have been consumed, so the next region
    /// capture reuses its allocation instead of allocating a fresh frame.
    pub fn recycle(&mut self, image: Image) {
        keep_larger(&mut self.spare, image.rgba);
    }

    /// One copy of output `index`, read back through `readback` once the compositor has it.
    fn capture_with<T>(
        &mut self,
        stop: &AtomicBool,
        index: usize,
        readback: impl FnOnce(&File, (u32, u32, usize), bool) -> Result<T, ScreencopyError>,
    ) -> Result<Option<T>, ScreencopyError> {
        let Some(part) = self
            .copy_outputs(&[index], stop)?
            .and_then(|mut copied| copied.pop())
        else {
            return Ok(None);
        };
        let Some(slot) = self.slots[index].as_ref() else {
            return Err(ScreencopyError::Failed("shm slot missing".into()));
        };
        let result = readback(&slot.file, part.size, part.y_invert);
        result
            .map(Some)
            .map_err(|error| self.invalidate_with(error))
    }

    /// False after an error cleared the connection's protocol state.
    #[must_use]
    #[allow(dead_code)] // clippy: no caller yet
    pub fn is_available(&self) -> bool {
        self.client.available
    }
}

/// One captured frame and the root-space grid it covers. For a single output the grid is that output;
/// for the desktop it is the canvas that every output was pasted into.
pub struct Captured {
    pub grid: Grid,
    pub image: Image,
}

/// A recording probe: the session that approved a copy of every output the region touches, and the
/// frame the recording writes.
pub struct Probe {
    pub session: Screencopy,
    /// The touched outputs in layout order: each index and its grid, with the frame size approved.
    pub outputs: Vec<(usize, Grid)>,
    /// The root-space region the probe was taken for.
    pub region: Rect,
    /// The frame the recording maps onto: the output's own grid for one output, else the region
    /// joined at the densest touched output's density.
    pub grid: Grid,
}

fn no_output() -> ScreencopyError {
    ScreencopyError::Failed("no output holds the capture target".into())
}

/// True when an output has a mode but no logical size. Such an output has an empty rectangle in the
/// layout, so the canvas and the hit tests skip it; a capture must refuse instead of dropping it.
fn lacks_logical_size(layout: &[Output]) -> bool {
    layout
        .iter()
        .any(|output| output.rect.w == 0 && output.px.0 > 0)
}

fn unplaced_output() -> ScreencopyError {
    ScreencopyError::Failed("xdg-output required for fractional scale".into())
}

fn invalidated() -> ScreencopyError {
    ScreencopyError::Failed("screencopy session was invalidated by an earlier error".into())
}

fn oversized_frame() -> ScreencopyError {
    ScreencopyError::Failed("desktop capture exceeds the raw-frame size limit".into())
}

/// Captures every output with a short-lived session and joins them into one desktop frame.
///
/// `Ok(None)` means the Wayland path is not available here. `Err` means setup or capture
/// was refused or failed; pass the result through [`decide`] and never substitute the X11 root.
pub fn capture_desktop(cursor: bool) -> Result<Option<Captured>, ScreencopyError> {
    let connected = Screencopy::connect().map_err(ScreencopyError::Failed)?;
    match connected {
        Some(mut session) => {
            session.draw_cursor = cursor;
            session.capture_all()
        }
        None => Ok(None),
    }
}

/// [`capture_desktop`], then `then` on the same connection while the session is still open. An overlay
/// run there needs no connection of its own. `Ok(None)` means the Wayland path is not available, and
/// `then` does not run.
pub fn capture_desktop_then<R>(
    cursor: bool,
    then: impl FnOnce(&Connection, &Captured) -> R,
) -> Result<Option<(Captured, R)>, ScreencopyError> {
    let Some(mut session) = Screencopy::connect().map_err(ScreencopyError::Failed)? else {
        return Ok(None);
    };
    session.draw_cursor = cursor;
    let Some(desktop) = session.capture_all()? else {
        return Ok(None);
    };
    // The overlay needs only the connection: release the shared-memory buffers before it opens.
    session.retire_all();
    let result = then(&session._conn, &desktop);
    Ok(Some((desktop, result)))
}

/// [`capture_desktop`] as a plain frame, for callers that only need the pixels.
pub fn capture_output(cursor: bool) -> Result<Option<Image>, ScreencopyError> {
    capture_desktop(cursor).map(|desktop| desktop.map(|desktop| desktop.image))
}

/// Captures the single output that `select` picks from the layout, as its own frame.
/// `Ok(None)` and `Err` mean the same as in [`capture_desktop`].
pub fn capture_selected(
    cursor: bool,
    select: impl FnOnce(&[Output]) -> Option<usize>,
) -> Result<Option<Captured>, ScreencopyError> {
    let Some(mut session) = Screencopy::connect().map_err(ScreencopyError::Failed)? else {
        return Ok(None);
    };
    session.draw_cursor = cursor;
    let layout = session.layout();
    let index = select(&layout).ok_or_else(no_output)?;
    let rect = layout.get(index).ok_or_else(no_output)?.rect;
    let Some(image) = session.capture_output_until(index, &AtomicBool::new(false))? else {
        return Ok(None);
    };
    let grid = Grid {
        rect,
        px: (image.width, image.height),
    };
    Ok(Some(Captured { grid, image }))
}

/// Refresh of the first Wayland output in millihertz, for pacing a screencast. `None` when there is
/// no Wayland connection, no screencopy or output global, or no current mode; the caller then paces
/// at its default.
pub fn output_refresh_millihz() -> Option<i32> {
    let mut session = Screencopy::connect().ok()??;
    session.refresh_millihz()
}

/// Connects and waits for the compositor to approve a copy of every output that `region` (root
/// space) touches. `Ok(None)` is the unavailable case; `Err` is refused or broken and must not
/// fall back.
pub fn probe_region(region: Rect) -> Result<Option<Probe>, ScreencopyError> {
    let Some(mut session) = Screencopy::connect().map_err(ScreencopyError::Failed)? else {
        return Ok(None);
    };
    let layout = session.layout();
    // An output without a logical size would be left out of the recording with no error, and its
    // part of the region would record as black. Refuse, as the desktop capture does.
    if lacks_logical_size(&layout) {
        return Err(unplaced_output());
    }
    let indices: Vec<usize> = layout
        .iter()
        .enumerate()
        .filter(|(_, output)| !output.is_empty() && output.rect.intersect(region).is_some())
        .map(|(index, _)| index)
        .collect();
    if indices.is_empty() {
        return Err(no_output());
    }
    // Every touched output is approved before any is awaited. The copies stay in their shm buffers,
    // which the recording's first frames then reuse.
    let copied = session
        .copy_outputs(&indices, &AtomicBool::new(false))?
        .ok_or_else(|| ScreencopyError::Failed("recording probe cancelled".into()))?;
    let touched: Vec<(usize, Grid)> = copied
        .iter()
        .map(|part| {
            let (width, height, _) = part.size;
            (
                part.index,
                Grid {
                    rect: layout[part.index].rect,
                    px: (width, height),
                },
            )
        })
        .collect();
    let grid = match touched.as_slice() {
        [] => return Err(no_output()),
        [(_, only)] => *only,
        _ => Grid {
            rect: region,
            px: outputs::joined_px(region, &touched).ok_or_else(oversized_frame)?,
        },
    };
    Ok(Some(Probe {
        session,
        outputs: touched,
        region,
        grid,
    }))
}

/// Binds every advertised `wl_output`, in registry order. A single bind takes only the first one,
/// which left every other monitor out of the capture. With an xdg-output manager, each output
/// also asks for its logical geometry, tagged with its index in `client.outputs`.
fn bind_outputs(
    registry: &WlRegistry,
    qh: &QueueHandle<Client>,
    client: &mut Client,
    xdg: Option<&ZxdgOutputManagerV1>,
) -> Vec<WlOutput> {
    let advertised: Vec<(u32, u32)> = client
        .globals
        .iter()
        .filter(|(_, interface, _)| interface.as_str() == "wl_output")
        .map(|(name, _, version)| (*name, *version))
        .collect();
    advertised
        .into_iter()
        .map(|(name, version)| {
            // Version 4 is the newest `wl_output` this crate generates bindings for.
            let output: WlOutput = registry.bind(name, version.min(4), qh, ());
            if let Some(xdg) = xdg {
                // The proxy is not kept: its events still reach `Client` through the index.
                let _ = xdg.get_xdg_output(&output, qh, client.outputs.len());
            }
            client.outputs.push(OutputState::new(output.id()));
            output
        })
        .collect()
}

/// Binds `I` to the first advertised global of its interface, at the newest version in `versions`
/// that the compositor offers. `Ok(None)` when no such global is advertised.
fn bind_optional<I>(
    registry: &WlRegistry,
    client: &Client,
    qh: &QueueHandle<Client>,
    versions: std::ops::RangeInclusive<u32>,
) -> Result<Option<I>, String>
where
    I: Proxy + 'static,
    Client: Dispatch<I, ()>,
{
    let interface = I::interface().name;
    let Some(&(name, _, advertised)) = client
        .globals
        .iter()
        .find(|(_, known, _)| known.as_str() == interface)
    else {
        return Ok(None);
    };
    if advertised < *versions.start() {
        return Err(format!(
            "{interface} v{advertised} is older than the v{} this capture needs",
            versions.start()
        ));
    }
    Ok(Some(registry.bind(
        name,
        advertised.min(*versions.end()),
        qh,
        (),
    )))
}

fn frame_len(width: u32, height: u32, stride: u32) -> Result<usize, ScreencopyError> {
    if width == 0 || height == 0 || width.checked_mul(4) != Some(stride) {
        return Err(ScreencopyError::Failed(
            "invalid screencopy buffer layout".into(),
        ));
    }
    crate::capture::bounded_frame_len(stride as usize, height).map_err(ScreencopyError::Failed)
}

/// Byte offset of the first pixel of output row `row` of a rect at `(x, y)` in a frame with `stride`
/// bytes per row. With `y_invert` the compositor stores rows bottom-up, so output row `y + row`
/// lives at source row `height - 1 - (y + row)`. The caller has already checked the rect fits.
#[must_use]
fn region_row_offset(stride: usize, height: u32, x: u32, y: u32, row: u32, y_invert: bool) -> u64 {
    let out_row = u64::from(y) + u64::from(row);
    let source = if y_invert {
        u64::from(height) - 1 - out_row
    } else {
        out_row
    };
    source * stride as u64 + u64::from(x) * BPP as u64
}

/// Largest byte range read in one call for a region narrower than its frame. Rows of such a region
/// are not adjacent in the frame, so one read covers a band of rows including the bytes between
/// them; the band buffer is kept in the session and dropped by [`Screencopy::retire_all`].
const REGION_BAND_BYTES: usize = 1 << 20;

/// Reads the `rect` rows of an `Xrgb8888` frame through `read_at` (offset, destination) and converts
/// them to RGBA in `buf`. The result equals `crop` of the whole-frame conversion, byte for byte.
/// `band` is scratch space for narrow regions, reused across calls and never larger than
/// [`REGION_BAND_BYTES`] unless one frame row is.
fn read_region_with(
    mut read_at: impl FnMut(&mut [u8], u64) -> Result<(), ScreencopyError>,
    (width, height): (u32, u32),
    rect: Rect,
    mut buf: Vec<u8>,
    y_invert: bool,
    band: &mut Vec<u8>,
) -> Result<Image, ScreencopyError> {
    let stride = width as usize * BPP;
    let row_bytes = rect.w as usize * BPP;
    let total = row_bytes * rect.h as usize;
    // Every byte of `buf` is overwritten by the reads below, so only the length change needs work:
    // a recycled buffer of the same size is reused without a full-frame zero fill.
    buf.resize(total, 0);
    if row_bytes == stride {
        let first = if y_invert { rect.h - 1 } else { 0 };
        let offset = region_row_offset(
            stride,
            height,
            rect.x as u32,
            rect.y as u32,
            first,
            y_invert,
        );
        read_at(&mut buf, offset)?;
        if y_invert {
            for row in 0..rect.h as usize / 2 {
                let opposite = (rect.h as usize - 1 - row) * row_bytes;
                let (before, after) = buf.split_at_mut(opposite);
                before[row * row_bytes..(row + 1) * row_bytes]
                    .swap_with_slice(&mut after[..row_bytes]);
            }
        }
    } else {
        // Consecutive rows sit `stride` bytes apart in the frame (in either row order), so a band of
        // `rows` rows is one range of `(rows - 1) * stride + row_bytes` bytes. Its gaps are read and
        // discarded, which costs less than one syscall per row.
        let rows_per_band = ((REGION_BAND_BYTES.saturating_sub(row_bytes) / stride) + 1)
            .min(rect.h as usize)
            .max(1) as u32;
        let offset_of = |row: u32| {
            region_row_offset(stride, height, rect.x as u32, rect.y as u32, row, y_invert)
        };
        let mut first = 0;
        while first < rect.h {
            let rows = rows_per_band.min(rect.h - first);
            let last = first + rows - 1;
            let start = offset_of(first).min(offset_of(last));
            let span = (rows as usize - 1) * stride + row_bytes;
            band.resize(span, 0);
            read_at(band.as_mut_slice(), start)?;
            for row in first..=last {
                let within = (offset_of(row) - start) as usize;
                let at = row as usize * row_bytes;
                buf[at..at + row_bytes].copy_from_slice(&band[within..within + row_bytes]);
            }
            first += rows;
        }
    }
    for pixel in buf.as_chunks_mut::<BPP>().0.iter_mut() {
        pixel.swap(0, 2);
        pixel[3] = 0xff;
    }
    Ok(Image {
        width: rect.w,
        height: rect.h,
        rgba: buf,
        captured_at: Instant::now(),
    })
}

/// True when `rect` is non-empty and lies wholly inside a `(width, height)` frame.
#[must_use]
fn region_within((width, height): (u32, u32), rect: Rect) -> bool {
    rect.w > 0
        && rect.h > 0
        && rect.x >= 0
        && rect.y >= 0
        && i64::from(rect.x) + i64::from(rect.w) <= i64::from(width)
        && i64::from(rect.y) + i64::from(rect.h) <= i64::from(height)
}

/// Keeps whichever buffer has the larger allocation, so recycling never shrinks a warm buffer.
///
/// The spare's length is part of that warmth: nothing on the hand-back paths
/// (`capture_output_until`/`capture_region_until` error and cancellation arms, and
/// [`Screencopy::recycle`]) truncates, clears or shrinks it, and the readbacks
/// resize it to exactly the frame length before filling it, so a steady-size
/// capture's `resize(len, 0)` is a no-op rather than a per-frame zero fill.
/// Capacity alone is not enough to preserve that: a spare warmed by a region
/// capture can hold a full-frame allocation at region length, and dropping an
/// equal-capacity full-length recycled frame would leave the next full capture
/// zero-filling the delta. On a capacity tie the longer buffer wins.
///
/// Alternating sizes on one session do not evict and regrow the allocation:
/// `resize` to a shorter length keeps the capacity, the returned image carries
/// that capacity back through [`Screencopy::recycle`] when the caller hands it
/// back, and this function never replaces a spare with a smaller-capacity
/// candidate. A full capture after a region capture therefore only zero-fills
/// the length delta inside the retained allocation, which a second slot could
/// avoid only by retaining another full allocation; no allocation is saved.
fn keep_larger(spare: &mut Vec<u8>, candidate: Vec<u8>) {
    if candidate.capacity() > spare.capacity()
        || (candidate.capacity() == spare.capacity() && candidate.len() > spare.len())
    {
        *spare = candidate;
    }
}

/// Waits until the compositor has handled every request sent before this call, or `ROUNDTRIP_DEADLINE`
/// passes. A `wl_display.sync` callback marks that point; its `done` event is what ends the wait.
fn roundtrip_until(
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    conn: &Connection,
) -> Result<(), ScreencopyError> {
    let done = Arc::new(AtomicBool::new(false));
    let qh = queue.handle();
    let _callback = conn.display().sync(&qh, Arc::clone(&done));
    let stop = AtomicBool::new(false);
    let deadline = Instant::now() + ROUNDTRIP_DEADLINE;
    while !done.load(Ordering::Relaxed) {
        if !dispatch_until(queue, client, &stop, deadline)? {
            return Err(ScreencopyError::Failed("wayland roundtrip stopped".into()));
        }
    }
    Ok(())
}

/// Wait for a batch of events without getting stuck behind a silent compositor.
fn dispatch_until(
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<bool, ScreencopyError> {
    let failed = |e| ScreencopyError::Failed(format!("wayland I/O: {e}"));
    while !stop.load(Ordering::Relaxed) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ScreencopyError::Failed("screencopy timed out".into()));
        }
        if queue
            .dispatch_pending(client)
            .map_err(|e| ScreencopyError::Failed(format!("wayland dispatch: {e}")))?
            != 0
        {
            return Ok(true);
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let flags = match queue.flush() {
            Ok(()) => PollFlags::IN,
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                PollFlags::IN | PollFlags::OUT
            }
            Err(e) => return Err(failed(e)),
        };
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: remaining
                .min(Duration::from_millis(25))
                .subsec_nanos()
                .into(),
        };
        let mut fds = [PollFd::from_borrowed_fd(guard.connection_fd(), flags)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(_)
                if fds[0]
                    .revents()
                    .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR) =>
            {
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(failed(e)),
                }
            }
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(ScreencopyError::Failed(format!("wayland poll: {e}"))),
        }
    }
    Ok(false)
}

/// A temporary file for the shm pool, unlinked at once: it lives while the descriptors do.
/// Prefers `/dev/shm` (RAM-backed, as the X11 capture segment does): a `/tmp` on disk would
/// write every full-frame copy out to storage.
pub(crate) fn temp_file(size: u64) -> Result<std::fs::File, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = if Path::new("/dev/shm").is_dir() {
        PathBuf::from("/dev/shm")
    } else {
        std::env::temp_dir()
    };
    let path = dir.join(format!("flamewm-shm-{}-{nanos}", std::process::id()));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("shm file: {e}"))?;
    let _ = std::fs::remove_file(&path);
    file.set_len(size).map_err(|e| format!("shm size: {e}"))?;
    Ok(file)
}

impl Dispatch<WlRegistry, ()> for Client {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => state.globals.push((name, interface, version)),
            wl_registry::Event::GlobalRemove { name } => {
                state.globals.retain(|(known, _, _)| *known != name);
            }
        }
    }
}

impl Dispatch<WlCallback, Arc<AtomicBool>> for Client {
    fn event(
        _: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        done: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_callback::Event::Done { .. } => done.store(true, Ordering::Relaxed),
        }
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &ZwlrScreencopyManagerV1,
        _: zwlr_screencopy_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &ZxdgOutputManagerV1,
        _: zxdg_output_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The user data is the index of the output in `Client::outputs`.
impl Dispatch<ZxdgOutputV1, usize> for Client {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(*index) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                output.x = x;
                output.y = y;
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.logical = Some((
                    u32::try_from(width).unwrap_or(0),
                    u32::try_from(height).unwrap_or(0),
                ));
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, ()> for Client {
    fn event(
        state: &mut Self,
        proxy: &WlOutput,
        event: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let is_first = state
            .outputs
            .first()
            .is_some_and(|first| first.id == proxy.id());
        let Some(output) = state
            .outputs
            .iter_mut()
            .find(|output| output.id == proxy.id())
        else {
            return;
        };
        match event {
            wl_output::Event::Geometry { x, y, .. } => {
                output.x = x;
                output.y = y;
            }
            // Only the current mode counts; advertised non-current modes are ignored.
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                refresh,
            } if flags.contains(wl_output::Mode::Current) => {
                output.mode = (
                    u32::try_from(width).unwrap_or(0),
                    u32::try_from(height).unwrap_or(0),
                );
                // The refresh pacing a screencast uses is the first output's, as it always was.
                if is_first {
                    state.output_refresh_millihz = Some(refresh);
                }
            }
            wl_output::Event::Scale { factor } => {
                output.scale = u32::try_from(factor).unwrap_or(1).max(1);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlShm, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: wl_shm::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShmPool, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: wl_shm_pool::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for Client {
    fn event(
        state: &mut Self,
        proxy: &WlBuffer,
        event: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // A release frees that buffer for reuse. It is only a hint: `ready` and `failed` end use too.
        if matches!(event, wl_buffer::Event::Release) {
            let id = proxy.id();
            state.busy_buffers.retain(|busy| *busy != id);
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for Client {
    fn event(
        state: &mut Self,
        proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        // Events for a copy that is no longer registered (a finished or earlier capture) are ignored.
        let id = proxy.id();
        let Client {
            frames,
            busy_buffers,
            ..
        } = state;
        let Some((_, frame)) = frames.iter_mut().find(|(known, _)| *known == id) else {
            return;
        };
        match event {
            Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                frame.buffer_seen = true;
                if let WEnum::Value(format @ (Format::Xrgb8888 | Format::Argb8888)) = format {
                    frame.format = Some((width, height, stride, format));
                }
            }
            Event::BufferDone => frame.buffer_done = true,
            Event::Flags {
                flags: WEnum::Value(flags),
            } => frame.y_invert = flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
            Event::Ready { .. } => {
                frame.ready = true;
                release_buffer(busy_buffers, frame.buffer.take());
            }
            Event::Failed => {
                frame.failed = true;
                release_buffer(busy_buffers, frame.buffer.take());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    #[test]
    fn stale_wayland_display_has_no_socket_to_connect_to() {
        let dir = std::env::temp_dir().join(format!("flamewm-shot-wl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("runtime dir");
        let runtime = Some(dir.as_path());
        assert!(wayland_socket_missing(Path::new("wayland-0"), runtime));
        std::fs::write(dir.join("wayland-0"), b"").expect("socket stand-in");
        assert!(!wayland_socket_missing(Path::new("wayland-0"), runtime));
        assert!(!wayland_socket_missing(&dir.join("wayland-0"), None));
        assert!(wayland_socket_missing(Path::new("wayland-0"), None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compositor_hint_is_used_only_for_a_live_socket() {
        let dir = std::env::temp_dir().join(format!("flamewm-shot-hint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("runtime dir");
        let runtime = Some(dir.as_os_str());
        let hint = |name: &'static str| Some(OsStr::new(name));

        // No hint (an X11 session) never selects Wayland.
        assert_eq!(hinted_socket(None, runtime), None);
        assert_eq!(hinted_socket(hint(""), runtime), None);
        // A hint whose socket is missing is stale.
        assert_eq!(hinted_socket(hint("wayland-flame"), runtime), None);
        // A plain file of that name is not a socket.
        std::fs::write(dir.join("wayland-file"), b"").expect("file stand-in");
        assert_eq!(hinted_socket(hint("wayland-file"), runtime), None);
        // A live socket resolves to its path, both relative and absolute.
        let _listener = UnixListener::bind(dir.join("wayland-flame")).expect("listener");
        assert_eq!(
            hinted_socket(hint("wayland-flame"), runtime),
            Some(dir.join("wayland-flame"))
        );
        assert_eq!(
            hinted_socket(Some(dir.join("wayland-flame").as_os_str()), None),
            Some(dir.join("wayland-flame"))
        );
        // A relative name without a usable runtime directory cannot be located.
        assert_eq!(hinted_socket(hint("wayland-flame"), None), None);
        assert_eq!(
            hinted_socket(hint("wayland-flame"), Some(OsStr::new("relative"))),
            None
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_layout_is_bounded_before_allocating_shared_memory() {
        assert_eq!(frame_len(7680, 4320, 30720).unwrap(), 132_710_400);
        assert!(frame_len(0, 1, 0).is_err());
        assert!(frame_len(1, 1, 8).is_err());
        assert!(frame_len(u32::MAX, 1, 4).is_err());
        assert!(frame_len(8192, 8192, 32768).is_err());
    }

    #[test]
    fn xrgb_rows_become_rgba_with_opaque_alpha() {
        // One pixel: B=10, G=20, R=30, X=0 in memory.
        let rgba = xrgb_to_rgba(&[10, 20, 30, 0], 1, 1, false).unwrap();
        assert_eq!(rgba, vec![30, 20, 10, 0xff]);
    }

    #[test]
    fn y_invert_reverses_row_order() {
        let top = [1, 1, 1, 0];
        let bottom = [2, 2, 2, 0];
        let src = [top, bottom].concat();
        let flipped = xrgb_to_rgba(&src, 1, 2, true).unwrap();
        assert_eq!(&flipped[..4], &[2, 2, 2, 0xff]);
        let straight = xrgb_to_rgba(&src, 1, 2, false).unwrap();
        assert_eq!(&straight[..4], &[1, 1, 1, 0xff]);
    }

    /// Region reads must equal `Image::crop` of the whole-frame conversion for every rect and
    /// row order, and must reuse a recycled buffer without leaking its old contents.
    #[test]
    fn region_read_matches_full_frame_crop() {
        let (width, height) = (5u32, 4u32);
        let frame: Vec<u8> = (0..(width * height * 4) as usize)
            .map(|i| (i * 37 % 251) as u8)
            .collect();
        let rects = [
            Rect {
                x: 0,
                y: 0,
                w: 5,
                h: 4,
            },
            Rect {
                x: 1,
                y: 0,
                w: 3,
                h: 2,
            },
            Rect {
                x: 0,
                y: 1,
                w: 5,
                h: 3,
            },
            Rect {
                x: 0,
                y: 3,
                w: 5,
                h: 1,
            },
            Rect {
                x: 4,
                y: 1,
                w: 1,
                h: 3,
            },
        ];
        let mut spare = vec![0xee; 200];
        let mut band = Vec::new();
        for y_invert in [false, true] {
            let full = Image {
                width,
                height,
                rgba: xrgb_to_rgba(&frame, width, height, y_invert).unwrap(),
                captured_at: Instant::now(),
            };
            for rect in rects {
                let expected = full.clone().crop(rect).unwrap();
                let read = read_region_with(
                    |dst, offset| {
                        let at = offset as usize;
                        dst.copy_from_slice(&frame[at..at + dst.len()]);
                        Ok(())
                    },
                    (width, height),
                    rect,
                    std::mem::take(&mut spare),
                    y_invert,
                    &mut band,
                )
                .unwrap();
                assert_eq!((read.width, read.height), (expected.width, expected.height));
                assert_eq!(read.rgba, expected.rgba, "{rect:?} invert={y_invert}");
                spare = read.rgba;
            }
        }
    }

    #[test]
    fn region_reads_group_rows_into_one_band() {
        let frame: Vec<u8> = (0..80).collect();
        for y_invert in [false, true] {
            for rect in [
                Rect {
                    x: 0,
                    y: 1,
                    w: 5,
                    h: 2,
                },
                Rect {
                    x: 1,
                    y: 1,
                    w: 3,
                    h: 2,
                },
            ] {
                let mut reads = 0;
                let mut band = Vec::new();
                let image = read_region_with(
                    |dst, offset| {
                        reads += 1;
                        let start = offset as usize;
                        dst.copy_from_slice(&frame[start..start + dst.len()]);
                        Ok(())
                    },
                    (5, 4),
                    rect,
                    Vec::new(),
                    y_invert,
                    &mut band,
                )
                .unwrap();
                let expected = Image {
                    width: 5,
                    height: 4,
                    rgba: xrgb_to_rgba(&frame, 5, 4, y_invert).unwrap(),
                    captured_at: Instant::now(),
                }
                .crop(rect)
                .unwrap();
                assert_eq!(reads, 1);
                assert_eq!(image.rgba, expected.rgba);
            }
        }
    }

    #[test]
    fn region_reads_split_rows_into_bands_under_the_cap() {
        // Rows of 279,996 bytes, 280,000 apart: a band fits three rows under the 1 MiB cap.
        let (width, height) = (70_000u32, 8u32);
        let stride = width as usize * BPP;
        let frame: Vec<u8> = (0..stride * height as usize)
            .map(|i| (i * 31 % 253) as u8)
            .collect();
        let rect = Rect {
            x: 1,
            y: 0,
            w: 69_999,
            h: height,
        };
        for y_invert in [false, true] {
            let mut reads = 0;
            let mut band = Vec::new();
            let image = read_region_with(
                |dst, offset| {
                    reads += 1;
                    let start = offset as usize;
                    dst.copy_from_slice(&frame[start..start + dst.len()]);
                    Ok(())
                },
                (width, height),
                rect,
                Vec::new(),
                y_invert,
                &mut band,
            )
            .unwrap();
            let expected = Image {
                width,
                height,
                rgba: xrgb_to_rgba(&frame, width, height, y_invert).unwrap(),
                captured_at: Instant::now(),
            }
            .crop(rect)
            .unwrap();
            assert_eq!(image.rgba, expected.rgba, "invert={y_invert}");
            assert_eq!(reads, 3);
            assert!(band.len() <= REGION_BAND_BYTES);
        }
    }

    #[test]
    fn region_row_offsets_follow_row_order() {
        // 3 pixels wide: stride 12. Rect starts at column 1, row 0.
        assert_eq!(region_row_offset(12, 3, 1, 0, 0, false), 4);
        assert_eq!(region_row_offset(12, 3, 1, 0, 1, false), 16);
        // Bottom-up storage: output row 0 is source row 2.
        assert_eq!(region_row_offset(12, 3, 1, 0, 0, true), 28);
        assert_eq!(region_row_offset(12, 3, 1, 0, 1, true), 16);
    }

    #[test]
    fn region_bounds_reject_empty_negative_and_overflowing_rects() {
        let size = (4, 3);
        assert!(region_within(
            size,
            Rect {
                x: 0,
                y: 0,
                w: 4,
                h: 3
            }
        ));
        assert!(region_within(
            size,
            Rect {
                x: 3,
                y: 2,
                w: 1,
                h: 1
            }
        ));
        assert!(!region_within(
            size,
            Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 1
            }
        ));
        assert!(!region_within(
            size,
            Rect {
                x: -1,
                y: 0,
                w: 1,
                h: 1
            }
        ));
        assert!(!region_within(
            size,
            Rect {
                x: 4,
                y: 0,
                w: 1,
                h: 1
            }
        ));
        assert!(!region_within(
            size,
            Rect {
                x: 0,
                y: 2,
                w: 1,
                h: 2
            }
        ));
    }

    #[test]
    fn recycling_keeps_the_larger_allocation() {
        let mut spare = Vec::with_capacity(64);
        keep_larger(&mut spare, Vec::with_capacity(16));
        assert!(spare.capacity() >= 64);
        keep_larger(&mut spare, Vec::with_capacity(256));
        assert!(spare.capacity() >= 256);
    }

    #[test]
    fn a_short_buffer_is_rejected_not_read_past() {
        assert_eq!(xrgb_to_rgba(&[0; 7], 1, 2, false), None);
    }

    #[test]
    fn a_finished_copy_is_forgotten_and_the_next_one_starts_clean() {
        let mut client = Client::connected();
        let id = ObjectId::null();
        assert!(client.begin_capture(id.clone()));
        let state = client.frame_mut(&id).expect("registered copy");
        state.format = Some((4, 4, 16, Format::Xrgb8888));
        state.buffer_seen = true;
        state.buffer_done = true;
        state.y_invert = true;
        state.ready = true;
        client.finish_capture(&id);
        assert!(client.frame(&id).is_none());
        assert!(client.begin_capture(id.clone()));
        let fresh = client.frame(&id).expect("registered copy");
        assert_eq!(fresh.format, None);
        assert!(!fresh.buffer_seen);
        assert!(!fresh.buffer_done);
        assert!(!fresh.y_invert);
        assert!(!fresh.ready);
        assert!(!fresh.failed);
        assert!(fresh.buffer.is_none());
    }

    #[test]
    fn invalidation_blocks_later_captures_and_forgets_copies_in_flight() {
        let mut client = Client::connected();
        let id = ObjectId::null();
        assert!(client.begin_capture(id.clone()));
        client.frame_mut(&id).expect("registered copy").ready = true;
        client.invalidate();
        assert!(!client.available);
        assert!(client.frame(&id).is_none());
        assert!(!client.begin_capture(id));
    }

    #[test]
    fn missing_protocol_is_the_only_fallback() {
        let result: Result<Option<u8>, ScreencopyError> = Ok(None);
        assert_eq!(decide(result), Decision::Fallback);
    }

    #[test]
    fn a_captured_frame_is_used_without_any_fallback() {
        assert_eq!(decide(Ok(Some(7u8))), Decision::Captured(7));
    }

    #[test]
    fn a_compositor_refusal_is_refused_not_replaced_by_x11() {
        let refusal = ScreencopyError::Refused("compositor refused the capture".into());
        let result: Result<Option<u8>, ScreencopyError> = Err(refusal.clone());
        assert_eq!(decide(result), Decision::Refuse(refusal));
    }

    #[test]
    fn a_broken_capture_is_refused_too() {
        let failure = ScreencopyError::Failed("read capture: EIO".into());
        let result: Result<Option<u8>, ScreencopyError> = Err(failure.clone());
        assert_eq!(decide(result), Decision::Refuse(failure));
    }

    #[test]
    fn a_refusal_converts_to_its_message_for_string_callers() {
        let refusal = ScreencopyError::Refused("compositor refused the capture".into());
        let text: String = refusal.into();
        assert_eq!(text, "compositor refused the capture");
    }

    #[test]
    fn an_output_with_a_mode_but_no_logical_size_is_refused_not_skipped() {
        let placed = Output {
            rect: Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            px: (1920, 1080),
        };
        // Fractional scale without xdg-output: the mode is known, the logical size is not.
        let unplaced = Output {
            rect: Rect {
                x: 1920,
                y: 0,
                w: 0,
                h: 0,
            },
            px: (2560, 1440),
        };
        // Not advertised yet: no mode and no size, which the callers skip rather than refuse.
        let pending = Output {
            rect: Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            px: (0, 0),
        };
        assert!(!lacks_logical_size(&[placed]));
        assert!(!lacks_logical_size(&[placed, pending]));
        assert!(lacks_logical_size(&[placed, unplaced]));
    }
}
