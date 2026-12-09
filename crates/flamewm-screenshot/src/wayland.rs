//! Full-output capture through `zwlr-screencopy-unstable-v1` on a native Wayland session.
//!
//! The X11 path reads the `XWayland` root, which never holds native Wayland windows. When the
//! compositor advertises the screencopy global, full-output captures use it instead. Pixels travel
//! through a `wl_shm` pool backed by an unlinked temporary file: the client writes nothing, reads
//! the file after `ready`, so no `unsafe` mapping is needed.

use std::fs::OpenOptions;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::time::{SystemTime, UNIX_EPOCH};

use wayland_client::backend::ObjectId;
use wayland_client::globals::{BindError, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::{self, WlBuffer};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, Format, WlShm};
use wayland_client::protocol::wl_shm_pool::{self, WlShmPool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::{
    self, ZwlrScreencopyManagerV1,
};

use crate::capture::Image;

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
    /// Screencopy exists but refused or broke. Every X11 root read would show XWayland windows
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

/// What the compositor announced and reported for one frame.
#[derive(Default)]
struct Frame {
    format: Option<(u32, u32, u32)>,
    buffer_seen: bool,
    buffer_done: bool,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

/// Dispatch target for the connection: owns the frame under capture, the identity of the frame
/// that may mutate it, and whether the connection is still usable. All three are cleared between
/// captures so events queued for an earlier frame cannot leak into a later one.
#[derive(Default)]
struct Client {
    frame: Frame,
    active_frame: Option<ObjectId>,
    available: bool,
}

impl Client {
    /// A newly connected session is usable until a protocol error invalidates it.
    fn connected() -> Self {
        Self {
            available: true,
            ..Self::default()
        }
    }

    /// Prepares state for `id`; returns `false` when the session was invalidated.
    fn begin_capture(&mut self, id: ObjectId) -> bool {
        if !self.available {
            return false;
        }
        self.frame = Frame::default();
        self.active_frame = Some(id);
        true
    }

    fn finish_capture(&mut self) {
        self.frame = Frame::default();
        self.active_frame = None;
    }

    fn invalidate(&mut self) {
        self.available = false;
        self.finish_capture();
    }

    fn accepts(&self, id: &ObjectId) -> bool {
        self.active_frame.as_ref() == Some(id)
    }
}

/// One Wayland connection, global list and bound screencopy objects, reused across captures.
///
/// Dropping this value releases the proxies and the connection. A dispatch error or invalid
/// roundtrip clears its protocol state; later `capture` calls return `Err` (never a silent X11
/// fallback). Call `connect` again to recover after a compositor restart.
pub struct Screencopy {
    _conn: Connection,
    _globals: GlobalList,
    queue: EventQueue<Client>,
    qh: QueueHandle<Client>,
    client: Client,
    manager: ZwlrScreencopyManagerV1,
    output: WlOutput,
    shm: WlShm,
}

impl Screencopy {
    /// Connects once and binds the screencopy globals once.
    ///
    /// `Ok(None)` means no `WAYLAND_DISPLAY`, no usable registry/shm, or no screencopy output:
    /// the caller falls back to X11. `Err` is a bind protocol error worth reporting.
    pub fn connect() -> Result<Option<Self>, String> {
        // `connect_to_env` reads WAYLAND_DISPLAY itself and fails when it is unset.
        let Ok(conn) = Connection::connect_to_env() else {
            return Ok(None);
        };
        let (globals, mut queue) = match registry_queue_init::<Client>(&conn) {
            Ok(globals) => globals,
            Err(error) => {
                eprintln!(
                    "flamewm-screenshot: wayland registry unavailable ({error}); falling back"
                );
                return Ok(None);
            }
        };
        let qh = queue.handle();
        let Some(manager) = bind_optional::<ZwlrScreencopyManagerV1>(&globals, &qh, 1..=3)? else {
            return Ok(None);
        };
        let Some(output) = bind_optional::<WlOutput>(&globals, &qh, 1..=4)? else {
            return Ok(None);
        };
        let shm: WlShm = match globals.bind(&qh, 1..=1, ()) {
            Ok(shm) => shm,
            Err(error) => {
                eprintln!("flamewm-screenshot: wl_shm unavailable ({error}); falling back");
                return Ok(None);
            }
        };
        let mut client = Client::connected();
        if let Err(error) = queue.roundtrip(&mut client) {
            eprintln!("flamewm-screenshot: wayland roundtrip failed ({error}); falling back");
            return Ok(None);
        }
        Ok(Some(Self {
            _conn: conn,
            _globals: globals,
            queue,
            qh,
            client,
            manager,
            output,
            shm,
        }))
    }

    /// Captures one full output on the existing connection.
    ///
    /// `Ok(Some)` is a frame. `Err` means screencopy exists but this capture failed, including a
    /// session an earlier error already invalidated: the caller must not fall back to X11 then.
    pub fn capture(&mut self) -> Result<Option<Image>, ScreencopyError> {
        if !self.client.available {
            return Err(ScreencopyError::Failed(
                "screencopy session was invalidated by an earlier error".into(),
            ));
        }
        let frame = self.manager.capture_output(1, &self.output, &self.qh, ());
        if !self.client.begin_capture(frame.id()) {
            return Err(ScreencopyError::Failed(
                "screencopy session was invalidated by an earlier error".into(),
            ));
        }
        let image = receive(
            &mut self.queue,
            &mut self.client,
            &self.shm,
            &self.qh,
            &frame,
        );
        frame.destroy();
        match image {
            Ok(image) => {
                self.client.finish_capture();
                Ok(Some(image))
            }
            Err(error) => {
                self.client.invalidate();
                eprintln!("flamewm-screenshot: screencopy failed ({error}); clearing session");
                Err(error)
            }
        }
    }

    /// False after an error cleared the connection's protocol state.
    #[must_use]
    pub fn is_available(&self) -> bool {
        self.client.available
    }
}

/// Captures the whole output with a short-lived session, for callers without a reusable handle.
///
/// `Ok(None)` means the Wayland path is not available here (no `WAYLAND_DISPLAY`, a compositor
/// that cannot complete registry/shm/roundtrip setup, or one that does not advertise screencopy
/// or an output). `Err` means screencopy exists but its capture was refused or failed; pass the
/// result through [`decide`] and never substitute the X11 root for it.
pub fn capture_output() -> Result<Option<Image>, ScreencopyError> {
    let connected = Screencopy::connect().map_err(ScreencopyError::Failed)?;
    match connected {
        Some(mut session) => session.capture(),
        None => Ok(None),
    }
}

/// Binds `I` if the compositor advertises it, `None` otherwise.
fn bind_optional<I>(
    globals: &GlobalList,
    qh: &QueueHandle<Client>,
    versions: std::ops::RangeInclusive<u32>,
) -> Result<Option<I>, String>
where
    I: wayland_client::Proxy + 'static,
    Client: Dispatch<I, ()>,
{
    match globals.bind::<I, _, _>(qh, versions, ()) {
        Ok(proxy) => Ok(Some(proxy)),
        Err(BindError::NotPresent) => Ok(None),
        Err(error) => Err(format!("wayland bind: {error}")),
    }
}

/// Drives one capture: announces the buffer, copies into a shm file, waits for `ready`.
fn receive(
    queue: &mut EventQueue<Client>,
    client: &mut Client,
    shm: &WlShm,
    qh: &QueueHandle<Client>,
    frame: &ZwlrScreencopyFrameV1,
) -> Result<Image, ScreencopyError> {
    let dispatch = |e: wayland_client::DispatchError| {
        ScreencopyError::Failed(format!("wayland dispatch: {e}"))
    };
    loop {
        queue.blocking_dispatch(client).map_err(dispatch)?;
        if client.frame.failed {
            return Err(ScreencopyError::Refused(
                "compositor refused the capture".into(),
            ));
        }
        // Every announced format was unusable. Report once instead of spinning forever. On v3+
        // wait for buffer_done so a multi-format offer cannot fail on its first, unusable entry;
        // v1/v2 send exactly one buffer event and never send buffer_done.
        if client.frame.format.is_none()
            && (client.frame.buffer_done || (frame.version() < 3 && client.frame.buffer_seen))
        {
            return Err(ScreencopyError::Failed(
                "unsupported compositor buffer format".into(),
            ));
        }
        let announced =
            client.frame.format.is_some() && (client.frame.buffer_done || frame.version() < 3);
        if announced {
            break;
        }
    }
    let (width, height, stride) = client
        .frame
        .format
        .ok_or_else(|| ScreencopyError::Failed("no buffer announced".into()))?;
    let size = u64::from(stride) * u64::from(height);
    let file = temp_file(size).map_err(ScreencopyError::Failed)?;
    let pool: WlShmPool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let buffer: WlBuffer = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        Format::Xrgb8888,
        qh,
        (),
    );
    frame.copy(&buffer);
    while !client.frame.ready && !client.frame.failed {
        queue.blocking_dispatch(client).map_err(dispatch)?;
    }
    if client.frame.failed {
        return Err(ScreencopyError::Refused(
            "compositor failed the copy".into(),
        ));
    }
    let mut raw = vec![0u8; size as usize];
    file.read_exact_at(&mut raw, 0)
        .map_err(|e| ScreencopyError::Failed(format!("read capture: {e}")))?;
    if !xrgb_to_rgba_in_place(&mut raw, width, height, client.frame.y_invert) {
        return Err(ScreencopyError::Failed("capture size mismatch".into()));
    }
    buffer.destroy();
    pool.destroy();
    Ok(Image {
        width,
        height,
        rgba: raw,
    })
}

/// A temporary file for the shm pool, unlinked at once: it lives while the descriptors do.
fn temp_file(size: u64) -> Result<std::fs::File, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("flamewm-shm-{}-{nanos}", std::process::id()));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("shm file: {e}"))?;
    let _ = std::fs::remove_file(&path);
    file.set_len(size).map_err(|e| format!("shm size: {e}"))?;
    Ok(file)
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

impl Dispatch<WlOutput, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: wl_output::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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
        _: &mut Self,
        _: &WlBuffer,
        _: wl_buffer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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
        // Late events from a previous capture must not mutate the current frame.
        if !state.accepts(&proxy.id()) {
            return;
        }
        let frame = &mut state.frame;
        match event {
            Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                frame.buffer_seen = true;
                if matches!(format, WEnum::Value(Format::Xrgb8888 | Format::Argb8888)) {
                    frame.format = Some((width, height, stride));
                }
            }
            Event::BufferDone => frame.buffer_done = true,
            Event::Flags {
                flags: WEnum::Value(flags),
            } => frame.y_invert = flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
            Event::Ready { .. } => frame.ready = true,
            Event::Failed => frame.failed = true,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn a_short_buffer_is_rejected_not_read_past() {
        assert_eq!(xrgb_to_rgba(&[0; 7], 1, 2, false), None);
    }

    #[test]
    fn reuse_clears_stale_frame_state_before_the_next_capture() {
        let mut client = Client::connected();
        let id = ObjectId::null();
        assert!(client.begin_capture(id.clone()));
        assert!(client.accepts(&id));
        client.frame = Frame {
            format: Some((4, 4, 16)),
            buffer_seen: true,
            buffer_done: true,
            y_invert: true,
            ready: true,
            failed: false,
        };
        client.finish_capture();
        assert!(!client.accepts(&id));
        assert!(client.begin_capture(id));
        assert_eq!(client.frame.format, None);
        assert!(!client.frame.buffer_seen);
        assert!(!client.frame.buffer_done);
        assert!(!client.frame.y_invert);
        assert!(!client.frame.ready);
        assert!(!client.frame.failed);
    }

    #[test]
    fn invalidation_blocks_later_captures_and_clears_frame_state() {
        let mut client = Client::connected();
        let id = ObjectId::null();
        assert!(client.begin_capture(id.clone()));
        client.frame.ready = true;
        client.invalidate();
        assert!(!client.available);
        assert!(!client.accepts(&id));
        assert!(!client.frame.ready);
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
}
