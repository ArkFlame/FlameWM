//! `zwlr-screencopy-unstable-v1` output capture.
//!
//! Smithay 0.7 ships no screencopy support, so this module implements the server side of the
//! wlr protocol directly. Scope is deliberately small: whole-output capture into `wl_shm` buffers
//! with full damage. Region capture, dmabuf buffers and cursor compositing are refused or not
//! advertised.
//!
//! Capture is asynchronous. A `copy` request queues a [`PendingCopy`] and asks for a redraw; the
//! render path already owns the renderer, so it reads the frame back once through the shared
//! offscreen path (`render::with_offscreen_pixels`) and hands the bytes to [`serve`].

use std::cell::RefCell;
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::io::{Seek, SeekFrom};
#[cfg(test)]
use std::os::fd::OwnedFd;
#[cfg(test)]
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(test)]
use flamewm_frame_source::{
    DamageRect, DmabufFrame, DmabufFrameSource, FrameFormat, LeaseError, SlotBook,
    validate_dmabuf_size,
};

use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use smithay::utils::{Clock, Monotonic};
use smithay::wayland::shm::with_buffer_contents_mut;
use wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_manager_v1::{
    self, ZwlrScreencopyManagerV1,
};

use crate::state::State;

/// Protocol version advertised. Version 3 adds `buffer_done`, which clients use to know every
/// buffer format was announced.
pub const VERSION: u32 = 3;

/// Bytes per pixel of the only advertised format, `Xrgb8888`.
const BPP: usize = 4;

/// A frame whose `copy` request is waiting for the next render. `with_damage` records a
/// `copy_with_damage` request so `serve` can send the required damage event before `ready`.
/// `output` is the exact name of the output the client's `wl_output` resolved to; the readback
/// must serve that output only. `overlay_cursor` is the client's cursor request.
pub struct PendingCopy {
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    pub with_damage: bool,
    pub output: String,
    pub overlay_cursor: bool,
}

/// One output's export ring: the slot book plus the dmabuf published into each slot, with the
/// inode of that buffer. Releases go by the lease token a frame carries, not by inode.
#[cfg(test)]
struct OutputExport {
    book: SlotBook,
    slots: Vec<Option<(DmabufFrame, u64)>>,
}

/// Exports each output's last published frame as a dmabuf for the portal consumer.
///
/// The DRM path renders an output into a slot chosen by [`DmabufExport::render_target`] and
/// publishes it with [`DmabufExport::publish`]. A consumer receives a dup of the current slot's
/// buffer from `next_dmabuf` and hands it back through `release`; a leased slot is never
/// re-published. A locked session publishes and serves nothing, and entering the lock drops the
/// pre-lock frame. Consumers never receive the producer's own fd, so closing their copy cannot
/// affect the ring.
#[cfg(test)]
pub struct DmabufExport {
    /// One entry per (fourcc, modifier) the GPU can import, preferred first.
    pub formats: Vec<FrameFormat>,
    /// Output served by the trait's `next_dmabuf`: the first output registered.
    primary: Option<String>,
    outputs: BTreeMap<String, OutputExport>,
    locked: bool,
}

#[cfg(test)]
impl DmabufExport {
    #[must_use]
    pub fn new(formats: Vec<FrameFormat>) -> Self {
        Self {
            formats,
            primary: None,
            outputs: BTreeMap::new(),
            locked: false,
        }
    }

    /// Creates the export ring for output `name` with `count` slots.
    pub fn register_output(&mut self, name: &str, count: usize) {
        let export = OutputExport {
            book: SlotBook::new(count),
            slots: (0..count).map(|_| None).collect(),
        };
        self.outputs.insert(name.to_owned(), export);
        if self.primary.is_none() {
            self.primary = Some(name.to_owned());
        }
    }

    /// Selects the output served by the trait's `next_dmabuf`. Unknown names are ignored.
    #[cfg_attr(test, allow(dead_code))]
    pub fn set_primary(&mut self, name: &str) {
        if self.outputs.contains_key(name) {
            self.primary = Some(name.to_owned());
        }
    }

    /// Removes the ring of an unplugged output. Returns `false` when `name` was not registered.
    ///
    /// The producer's fds close here. Dups already lent to consumers stay valid because the kernel
    /// keeps the buffer alive until they close, and their later `release` finds no slot and does
    /// nothing. Like wlroots destroying `zwlr_export_dmabuf` frames on output destroy, no new frame
    /// is served from the removed ring. If the primary output goes, the first remaining one takes
    /// over, or none does.
    pub fn unregister_output(&mut self, name: &str) -> bool {
        if self.outputs.remove(name).is_none() {
            return false;
        }
        if self.primary.as_deref() == Some(name) {
            self.primary = self.outputs.keys().next().cloned();
        }
        true
    }

    /// Slot the producer renders the next frame of `name` into, or `None` when none is free.
    /// Also `None` while locked: a locked session exports nothing, so rendering would be wasted.
    #[must_use]
    pub fn render_target(&self, name: &str) -> Option<usize> {
        if self.locked {
            return None;
        }
        self.outputs.get(name)?.book.render_target()
    }

    /// Publishes `buffer` as the current frame of `name` in `slot`, with `damage` since the
    /// previous frame. Refused for a buffer too small for its geometry, a locked session, or a
    /// slot a consumer leases.
    pub fn publish(
        &mut self,
        name: &str,
        slot: usize,
        buffer: DmabufFrame,
        damage: &[DamageRect],
    ) -> Result<u64, String> {
        let (size, ino) = fd_stat(&buffer.fd).ok_or("cannot stat dmabuf")?;
        validate_dmabuf_size(buffer.width, buffer.height, buffer.stride, size)
            .map_err(|error| format!("{error:?}"))?;
        let locked = self.locked;
        let export = self
            .outputs
            .get_mut(name)
            .ok_or_else(|| format!("unknown output {name}"))?;
        // Same buffer already current, nothing damaged, and no consumer holds it: the frame is
        // identical to the one served, so skip the publish and keep the sequence number.
        if !locked
            && damage.is_empty()
            && export.book.current() == Some(slot)
            && export.book.leases(slot) == 0
            && export.slots.get(slot).is_some_and(|held| {
                matches!(held, Some((frame, held_ino))
                    if *held_ino == ino
                        && frame.width == buffer.width
                        && frame.height == buffer.height
                        && frame.stride == buffer.stride
                        && frame.modifier == buffer.modifier)
            })
        {
            return Ok(export.book.seq());
        }
        let seq = export
            .book
            .publish(slot, damage, locked)
            .map_err(|error| format!("{error:?}"))?;
        // The book bounds-checked `slot` and proved no lease holds it, so the old buffer is free.
        export.slots[slot] = Some((buffer, ino));
        Ok(seq)
    }

    /// Damage of the current frame of `name`; empty when nothing is published or locked.
    #[must_use]
    pub fn damage(&self, name: &str) -> &[DamageRect] {
        self.outputs
            .get(name)
            .map(|export| export.book.damage())
            .unwrap_or_default()
    }

    /// Called on lock (`true`) and unlock (`false`). Locking drops every current frame and the
    /// producer's buffer behind it, so no pre-lock fd stays open for the whole lock.
    pub fn set_locked(&mut self, locked: bool) {
        self.locked = locked;
        if locked {
            for export in self.outputs.values_mut() {
                export.book.invalidate();
                export.slots.iter_mut().for_each(|slot| *slot = None);
            }
        }
    }

    /// Leases the current frame of `name` and returns a dup of its dmabuf.
    pub fn next_dmabuf_for(&mut self, name: &str) -> Result<DmabufFrame, String> {
        let locked = self.locked;
        let export = self
            .outputs
            .get_mut(name)
            .ok_or_else(|| format!("unknown output {name}"))?;
        let token = export.book.lease(locked).map_err(|error| match error {
            LeaseError::Locked => "session is locked".to_owned(),
            LeaseError::NoFrame => format!("no frame published for {name}"),
            LeaseError::NoSlot => format!("every lease slot for {name} is held"),
        })?;
        let lent = match export.slots.get(token.slot()).and_then(Option::as_ref) {
            Some((buffer, _)) => buffer
                .fd
                .try_clone()
                .map(|fd| DmabufFrame {
                    fd,
                    width: buffer.width,
                    height: buffer.height,
                    stride: buffer.stride,
                    modifier: buffer.modifier,
                    lease: Some(token),
                })
                .map_err(|error| error.to_string()),
            None => Err("published slot has no buffer".to_owned()),
        };
        if lent.is_err() {
            export.book.release(token);
        }
        lent
    }
}

#[cfg(test)]
impl DmabufFrameSource for DmabufExport {
    fn export_formats(&self) -> Vec<FrameFormat> {
        self.formats.clone()
    }

    fn next_dmabuf(&mut self) -> Result<DmabufFrame, String> {
        let name = self
            .primary
            .clone()
            .ok_or("no output registered for export")?;
        self.next_dmabuf_for(&name)
    }

    fn release(&mut self, frame: DmabufFrame) {
        // The frame carries the token its lease was granted under. A frame without one, a double
        // release or a stale token matches no live lease in any book, so nothing else is ended.
        if let Some(token) = frame.lease {
            for export in self.outputs.values_mut() {
                if export.book.release(token) {
                    break;
                }
            }
        }
        // `frame.fd` closes here.
    }
}

/// Size and inode of the dmabuf behind `fd`, from one dup. Dups of one buffer share the inode.
///
/// The size is read the way wlroots reads plane sizes: `lseek(fd, 0, SEEK_END)`. dma-buf fds answer
/// that seek with the buffer size; `fstat` does not reliably report it. The seek runs on a dup,
/// which shares the file offset; a dmabuf fd is never read or written, so that is harmless.
#[cfg(test)]
fn fd_stat(fd: &OwnedFd) -> Option<(u64, u64)> {
    let mut file = std::fs::File::from(fd.try_clone().ok()?);
    let size = file.seek(SeekFrom::End(0)).ok()?;
    let ino = file.metadata().ok()?.ino();
    Some((size, ino))
}

/// Per-output view of a [`DmabufExport`]: one output's ring as a [`DmabufFrameSource`], so a
/// consumer bound to a single output (the screenshot portal) needs no knowledge of the others.
#[cfg(test)]
pub struct OutputFrameSource<'a> {
    export: &'a mut DmabufExport,
    name: String,
}

#[cfg(test)]
impl<'a> OutputFrameSource<'a> {
    pub fn new(export: &'a mut DmabufExport, name: &str) -> Self {
        Self {
            export,
            name: name.to_owned(),
        }
    }
}

#[cfg(test)]
impl DmabufFrameSource for OutputFrameSource<'_> {
    fn export_formats(&self) -> Vec<FrameFormat> {
        self.export.formats.clone()
    }

    fn next_dmabuf(&mut self) -> Result<DmabufFrame, String> {
        self.export.next_dmabuf_for(&self.name)
    }

    fn release(&mut self, frame: DmabufFrame) {
        self.export.release(frame);
    }
}

/// Full-frame damage box for `copy_with_damage`: the whole announced frame, matching wlroots and
/// jay in `.vendor/**`. `ZwlrScreencopyFrameV1::damage` exists in the pinned wayland-protocols-wlr
/// 0.3.12, so emitting damage is supported; refusing the request would lose a valid client path.
fn full_damage(width: u32, height: u32) -> (u32, u32, u32, u32) {
    (0, 0, width, height)
}

/// Keeps only queued copies whose frame resource is still alive, so detached clients are skipped.
/// Filters in place: the queue's allocation is reused, not replaced by a second Vec.
fn live_pending<T>(mut pending: Vec<T>, is_alive: impl Fn(&T) -> bool) -> Vec<T> {
    pending.retain(|item| is_alive(item));
    pending
}

fn checked_buffer_len(width: u64, height: u64, stride: u64) -> Option<usize> {
    let minimum_stride = width.checked_mul(BPP as u64)?;
    if stride < minimum_stride {
        return None;
    }
    usize::try_from(stride.checked_mul(height)?).ok()
}

fn valid_capture_size(width: u32, height: u32) -> bool {
    i32::try_from(width).is_ok()
        && i32::try_from(height).is_ok()
        && width.checked_mul(BPP as u32).is_some()
}

/// Drops queued copies whose frame died (client destroyed it or disconnected), keeping order. The
/// render path calls this before any readback, so a group of dead frames costs no GPU work.
pub fn live_copies(pending: Vec<PendingCopy>) -> Vec<PendingCopy> {
    live_pending(pending, |copy: &PendingCopy| copy.frame.is_alive())
}

/// Per-frame user data: whether `copy` has already been used, whether a `failed` event has been
/// sent (or is due), and the size announced to the client, which the copied buffer must match.
pub struct FrameData {
    used: AtomicBool,
    failed: AtomicBool,
    width: u32,
    height: u32,
    output: String,
    overlay_cursor: bool,
}

/// Resolve a requested resource against live outputs without substituting a different monitor.
fn live_output<'a, T: PartialEq + 'a>(
    requested: Option<&T>,
    outputs: impl IntoIterator<Item = &'a T>,
) -> Option<&'a T> {
    let requested = requested?;
    outputs.into_iter().find(|output| *output == requested)
}

/// What a `copy` request is allowed to do with a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyAction {
    /// The single allowed use was already consumed: post `AlreadyUsed`.
    AlreadyUsed,
    /// The frame was already refused: emit nothing and queue nothing.
    Ignore,
    /// Send one `failed` event.
    Fail,
    /// Queue the copy for the next paint.
    Queue,
}

impl FrameData {
    /// `refused` marks the `failed` event already sent at frame creation.
    fn new(width: u32, height: u32, refused: bool) -> Self {
        Self {
            used: AtomicBool::new(false),
            failed: AtomicBool::new(refused),
            width,
            height,
            output: String::new(),
            overlay_cursor: false,
        }
    }

    /// A frame bound to the resolved `output`. `refused` must be set when the output is unknown.
    fn for_output(
        width: u32,
        height: u32,
        refused: bool,
        output: String,
        overlay_cursor: bool,
    ) -> Self {
        Self {
            output,
            overlay_cursor,
            ..Self::new(width, height, refused)
        }
    }

    /// Marks the frame refused and reports whether a `failed` event is still due.
    fn mark_failed(&self) -> bool {
        !self.failed.swap(true, Ordering::Relaxed)
    }

    /// Decides the fate of a `copy` request, consuming the frame's single allowed use. The
    /// current lock state is checked here: a frame created before `lock()` must not yield pixels.
    fn copy_action(&self, locked: bool) -> CopyAction {
        if self.used.swap(true, Ordering::Relaxed) {
            return CopyAction::AlreadyUsed;
        }
        if self.failed.load(Ordering::Relaxed) {
            return CopyAction::Ignore;
        }
        if locked {
            return CopyAction::Fail;
        }
        if self.width == 0 || self.height == 0 {
            return CopyAction::Fail;
        }
        CopyAction::Queue
    }
}

/// Converts an RGBA readback (`Abgr8888` bytes in memory order R, G, B, A) into `Xrgb8888` rows
/// with a stride of `width * 4`. `flip_rows` reverses row order for flipped outputs, matching the
/// PPM dump. Writes into `out`, reusing its allocation: every byte is overwritten, so a buffer that
/// already has the right length is not zeroed first. Returns `false` when `rgba` is not exactly
/// `width * height * 4` bytes.
fn xrgb_rows_into(
    rgba: &[u8],
    width: u32,
    height: u32,
    flip_rows: bool,
    out: &mut Vec<u8>,
) -> bool {
    let Some(total) =
        checked_buffer_len(width.into(), height.into(), u64::from(width) * BPP as u64)
    else {
        return false;
    };
    let Some(row) = usize::try_from(u64::from(width) * BPP as u64).ok() else {
        return false;
    };
    if rgba.len() != total {
        return false;
    }
    if row == 0 {
        out.clear();
        return true;
    }
    if out.len() != rgba.len() {
        out.resize(rgba.len(), 0);
    }
    let rows = height as usize;
    for (index, line) in rgba.chunks_exact(row).enumerate() {
        let target = if flip_rows { rows - 1 - index } else { index };
        let dst = &mut out[target * row..(target + 1) * row];
        for (dst_px, px) in dst
            .as_chunks_mut::<BPP>()
            .0
            .iter_mut()
            .zip(line.as_chunks::<BPP>().0.iter())
        {
            // Source word (little endian) is R | G<<8 | B<<16 | A<<24. Little-endian `Xrgb8888`
            // stores B, G, R, X, so R and B swap places and the top byte becomes 0xff. One word
            // operation per pixel, same bytes as the byte-by-byte copy it replaces.
            let v = u32::from_le_bytes(*px);
            let word = (v & 0x0000_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16) | 0xff00_0000;
            *dst_px = word.to_le_bytes();
        }
    }
    true
}

/// `CLOCK_MONOTONIC` now, split the way `ready` expects. Same clock domain as the
/// `wp_presentation` feedback and frame-callback stamps elsewhere in this crate.
pub(crate) fn timestamp() -> (u32, u32, u32) {
    let now: Duration = Clock::<Monotonic>::new().now().into();
    split_timestamp_nanos(now.as_nanos() as u64)
}

/// Splits nanoseconds into `(tv_sec_hi, tv_sec_lo, tv_nsec)` for `zwlr_screencopy_frame_v1.ready`.
fn split_timestamp_nanos(nanos: u64) -> (u32, u32, u32) {
    let secs = nanos / 1_000_000_000;
    let nsec = (nanos % 1_000_000_000) as u32;
    ((secs >> 32) as u32, secs as u32, nsec)
}

/// Writes `xrgb` (stride `width * 4`) into a client `wl_shm` buffer.
///
/// Refuses any buffer whose format, size or stride differs from what was announced, so the
/// copy can never run past the pool.
#[allow(unsafe_code)]
fn write_buffer(buffer: &WlBuffer, width: u32, height: u32, xrgb: &[u8]) -> Result<(), String> {
    let row_u64 = u64::from(width) * BPP as u64;
    let row = usize::try_from(row_u64).map_err(|_| "buffer row is too large")?;
    let total = checked_buffer_len(width.into(), height.into(), row_u64)
        .ok_or("buffer size is too large")?;
    if xrgb.len() != total {
        return Err("readback size mismatch".into());
    }
    with_buffer_contents_mut(buffer, |ptr, pool_len, data| {
        if !matches!(data.format, Format::Xrgb8888 | Format::Argb8888)
            || i32::try_from(width).ok() != Some(data.width)
            || i32::try_from(height).ok() != Some(data.height)
            || usize::try_from(data.stride).ok() != Some(row)
        {
            return Err("buffer does not match the announced frame".to_owned());
        }
        let offset = usize::try_from(data.offset).map_err(|_| "negative buffer offset")?;
        let end = offset.checked_add(total).ok_or("buffer offset overflows")?;
        if end > pool_len {
            return Err("buffer is smaller than its geometry".to_owned());
        }
        // SAFETY: `with_buffer_contents_mut` hands out a pointer to the mapped pool of `pool_len`
        // bytes for the duration of this closure. `end <= pool_len` was checked above, and `xrgb`
        // holds exactly `total` bytes, so the copy stays inside the pool and reads only from
        // `xrgb`.
        unsafe { std::ptr::copy_nonoverlapping(xrgb.as_ptr(), ptr.add(offset), total) };
        Ok(())
    })
    .map_err(|error| format!("not a wl_shm buffer: {error:?}"))?
}

/// Finishes queued copies from one readback. Each live frame gets `ready` on success or `failed`
/// when its buffer cannot take the pixels; a `copy_with_damage` frame also gets a full-frame
/// `damage` event between `flags` and `ready`, as in wlroots and jay. Dead frames are skipped.
///
/// The rows are kept in readback order, never reversed. The readback is already the output's
/// transformed image in top-down order, and clients apply the transform the output advertises
/// (`Flipped180` included). Reversing rows here made clients apply that flip a second time, so
/// captures came back mirrored vertically.
pub fn serve(
    pending: Vec<PendingCopy>,
    width: u32,
    height: u32,
    stamp: (u32, u32, u32),
    rgba: &[u8],
) {
    // Dead frames take no pixels, so a readback whose copies all died skips the frame-sized
    // conversion entirely.
    let live = live_copies(pending);
    if live.is_empty() {
        return;
    }
    XRGB_SCRATCH.with_borrow_mut(|xrgb| {
        if !xrgb_rows_into(rgba, width, height, false, xrgb) {
            fail(live);
            return;
        }
        // One capture instant for every frame of this readback: they all show the same pixels.
        let (hi, lo, nsec) = stamp;
        for copy in live {
            // A destroyed buffer must not be reported as filled.
            if !copy.buffer.is_alive() {
                copy.frame.failed();
                continue;
            }
            match write_buffer(&copy.buffer, width, height, xrgb.as_slice()) {
                Ok(()) => {
                    copy.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                    if copy.with_damage {
                        let (x, y, damage_width, damage_height) = full_damage(width, height);
                        copy.frame.damage(x, y, damage_width, damage_height);
                    }
                    copy.frame.ready(hi, lo, nsec);
                }
                Err(reason) => {
                    flamewm_api::diag_eprintln!("flamewm-wayland: screencopy refused: {reason}");
                    copy.frame.failed();
                }
            }
        }
    });
}

thread_local! {
    /// Xrgb conversion of the last readback. Kept between captures so a capture does not allocate a
    /// frame-sized buffer each time; the render thread is the only caller of `serve`.
    static XRGB_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Fails every live queued copy, used when the readback itself cannot run.
pub fn fail(pending: Vec<PendingCopy>) {
    for copy in live_pending(pending, |copy: &PendingCopy| copy.frame.is_alive()) {
        copy.frame.failed();
    }
}

impl State {
    /// Advertises `zwlr_screencopy_manager_v1` to every client outside a sandbox. A locked session
    /// refuses capture outright (see `capture_frame`).
    pub fn init_screencopy(&mut self) {
        let _ = self
            .display
            .create_global::<State, ZwlrScreencopyManagerV1, ()>(VERSION, ());
    }

    /// Size of the primary output in physical pixels, including nested backends without a mode.
    #[must_use]
    pub fn screencopy_output_size(&self) -> (u32, u32) {
        let size = self.physical_output_size();
        (size.w.max(0) as u32, size.h.max(0) as u32)
    }

    /// The size a new frame announces for `output`; (0, 0) when it has none.
    fn output_capture_size(&self, output: &smithay::output::Output) -> (u32, u32) {
        output.current_mode().map_or_else(
            || {
                if *output == self.output {
                    self.screencopy_output_size()
                } else {
                    (0, 0)
                }
            },
            |mode| (mode.size.w.max(0) as u32, mode.size.h.max(0) as u32),
        )
    }

    /// [`Self::output_capture_size`] by name; `None` when no live output has it.
    #[must_use]
    pub(crate) fn screencopy_capture_size(&self, name: &str) -> Option<(u32, u32)> {
        std::iter::once(&self.output)
            .chain(self.output_handles.iter())
            .find(|output| output.name() == name)
            .map(|output| self.output_capture_size(output))
    }
}

/// Sends the `Xrgb8888` buffer description for a new frame, or `failed` while locked. A locked
/// session never yields pixels, so a capture cannot reveal what the lock covers.
fn announce(frame: &ZwlrScreencopyFrameV1, size: (u32, u32), locked: bool) {
    if locked {
        frame.failed();
        return;
    }
    let (width, height) = size;
    if !valid_capture_size(width, height) {
        frame.failed();
        return;
    }
    let stride = width * BPP as u32;
    frame.buffer(Format::Xrgb8888, width, height, stride);
    if frame.version() >= 3 {
        frame.buffer_done();
    }
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn can_view(client: Client, _global_data: &()) -> bool {
        crate::compat::global_visible(&client, "zwlr_screencopy_manager_v1")
    }

    fn bind(
        _state: &mut Self,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _data: &(),
        _handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => {
                let locked = state.session_locked;
                let requested = smithay::output::Output::from_resource(&output);
                // Match the actual live handle. Never substitute the primary for an unknown or
                // unplugged output, even if a stale wl_output resource still exists.
                let target_output = live_output(
                    requested.as_ref(),
                    std::iter::once(&state.output).chain(state.output_handles.iter()),
                );
                let target = target_output
                    .map(smithay::output::Output::name)
                    .filter(|name| !name.is_empty());
                let size = target_output.map_or((0, 0), |output| state.output_capture_size(output));
                // An unknown or unnamed wl_output is refused.
                let refused = locked || target.is_none() || !valid_capture_size(size.0, size.1);
                let data = FrameData::for_output(
                    size.0,
                    size.1,
                    refused,
                    target.unwrap_or_default(),
                    overlay_cursor != 0,
                );
                let frame = data_init.init(frame, data);
                announce(&frame, size, refused);
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion { frame, .. } => {
                // Region capture is not implemented: refuse, the client falls back to full output.
                let data = FrameData::new(0, 0, true);
                let frame = data_init.init(frame, data);
                frame.failed();
            }
            zwlr_screencopy_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, FrameData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &FrameData,
        _handle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let with_damage = matches!(
            request,
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { .. }
        );
        match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer }
            | zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                match data.copy_action(state.session_locked) {
                    CopyAction::AlreadyUsed => {
                        resource.post_error(
                            zwlr_screencopy_frame_v1::Error::AlreadyUsed,
                            "frame already copied",
                        );
                        return;
                    }
                    // A refused frame (locked session or region capture) emits nothing further
                    // and can never be queued, so it cannot yield pixels on a later `copy`.
                    CopyAction::Ignore | CopyAction::Fail => {
                        if data.mark_failed() {
                            resource.failed();
                        }
                        return;
                    }
                    CopyAction::Queue => {}
                }
                // The render path drains these on the next paint; refuse copies beyond the bound
                // so one client cannot queue frames faster than they can be served.
                if !crate::state::has_paint_queue_room(
                    state.screencopy_pending.len() + crate::render::screencopy_in_flight(),
                ) {
                    if data.mark_failed() {
                        resource.failed();
                    }
                    return;
                }
                state.screencopy_pending.push(PendingCopy {
                    frame: resource.clone(),
                    buffer,
                    with_damage,
                    output: data.output.clone(),
                    overlay_cursor: data.overlay_cursor,
                });
                state.request_redraw();
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        resource: &ZwlrScreencopyFrameV1,
        _data: &FrameData,
    ) {
        state
            .screencopy_pending
            .retain(|copy| copy.frame.id() != resource.id());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_buffer_len_rejects_32_bit_overflow() {
        assert_eq!(checked_buffer_len(1, 2, 4), Some(8));
        assert_eq!(
            checked_buffer_len(
                u64::from(u32::MAX),
                u64::from(u32::MAX),
                u64::from(u32::MAX) * 4
            ),
            None
        );
        assert_eq!(checked_buffer_len(2, 2, 7), None);
        assert!(!valid_capture_size(2_147_483_648, 1));
        assert!(!valid_capture_size(u32::MAX, 1));
    }

    /// Test wrapper: the conversion into a fresh buffer, `None` on a size mismatch.
    fn xrgb_rows(rgba: &[u8], width: u32, height: u32, flip_rows: bool) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        xrgb_rows_into(rgba, width, height, flip_rows, &mut out).then_some(out)
    }

    #[test]
    fn timestamp_split_carries_high_seconds_and_nanos() {
        assert_eq!(split_timestamp_nanos(0), (0, 0, 0));
        assert_eq!(split_timestamp_nanos(1_500_000_000), (0, 1, 500_000_000));
        // 2^32 whole seconds plus 7 ns: the high word is 1, the low word 0.
        let nanos = (1u64 << 32) * 1_000_000_000 + 7;
        assert_eq!(split_timestamp_nanos(nanos), (1, 0, 7));
    }

    #[test]
    fn rgba_readback_becomes_xrgb_rows_with_opaque_alpha() {
        // One pixel read back as R=30, G=20, B=10, A=0.
        let xrgb = xrgb_rows(&[30, 20, 10, 0], 1, 1, false).unwrap();
        assert_eq!(xrgb, vec![10, 20, 30, 0xff]);
    }

    #[test]
    fn flipped_outputs_reverse_row_order() {
        let src = [[1, 1, 1, 0], [2, 2, 2, 0]].concat();
        let flipped = xrgb_rows(&src, 1, 2, true).unwrap();
        assert_eq!(&flipped[..4], &[2, 2, 2, 0xff]);
        let straight = xrgb_rows(&src, 1, 2, false).unwrap();
        assert_eq!(&straight[..4], &[1, 1, 1, 0xff]);
    }

    /// The pre-change algorithm, kept here as the byte-exact oracle for `xrgb_rows`.
    fn xrgb_rows_reference(rgba: &[u8], width: u32, _height: u32, flip_rows: bool) -> Vec<u8> {
        let row = width as usize * BPP;
        let mut out = Vec::with_capacity(rgba.len());
        let mut lines: Vec<&[u8]> = rgba.chunks_exact(row).collect();
        if flip_rows {
            lines.reverse();
        }
        for line in lines {
            for px in line.as_chunks::<BPP>().0 {
                out.extend_from_slice(&[px[2], px[1], px[0], 0xff]);
            }
        }
        out
    }

    #[test]
    fn xrgb_rows_matches_the_reference_on_a_3x2_fixture() {
        // Six pixels, each with four distinct bytes, so any swapped channel or row shows up.
        let src: Vec<u8> = (0u8..24).collect();
        let straight = xrgb_rows(&src, 3, 2, false).unwrap();
        assert_eq!(straight, xrgb_rows_reference(&src, 3, 2, false));
        assert_eq!(&straight[..4], &[2, 1, 0, 0xff]);
        assert_eq!(&straight[12..16], &[14, 13, 12, 0xff]);
        let flipped = xrgb_rows(&src, 3, 2, true).unwrap();
        assert_eq!(flipped, xrgb_rows_reference(&src, 3, 2, true));
        assert_eq!(&flipped[..4], &[14, 13, 12, 0xff]);
        assert_eq!(flipped.len(), 24);
    }

    #[test]
    fn a_readback_that_does_not_match_the_geometry_is_rejected() {
        assert_eq!(xrgb_rows(&[0; 7], 1, 2, false), None);
    }

    #[test]
    fn region_frame_then_copy_sends_only_one_failure() {
        // Region capture announces `failed` at creation; a later `copy` must emit no second event.
        let data = FrameData::new(0, 0, true);
        assert!(data.failed.load(Ordering::Relaxed));
        assert!(!data.mark_failed());
        assert_eq!(data.copy_action(false), CopyAction::Ignore);
        assert_eq!(data.copy_action(false), CopyAction::AlreadyUsed);
    }

    #[test]
    fn locked_frame_then_copy_is_not_queued() {
        // A locked frame keeps its real geometry, so only the refusal flag can stop a copy.
        let data = FrameData::new(1920, 1080, true);
        assert_eq!(data.copy_action(true), CopyAction::Ignore);
        assert!(data.failed.load(Ordering::Relaxed));
        // An unlocked zero-sized frame still gets exactly one failure.
        let zero = FrameData::new(0, 0, false);
        assert_eq!(zero.copy_action(false), CopyAction::Fail);
        assert!(zero.mark_failed());
        assert!(!zero.mark_failed());
        assert_eq!(zero.copy_action(false), CopyAction::AlreadyUsed);
    }

    #[test]
    fn a_frame_locked_after_creation_is_failed_once_and_never_queued() {
        let data = FrameData::new(64, 64, false);
        assert_eq!(data.copy_action(true), CopyAction::Fail);
        assert!(data.mark_failed());
        assert!(!data.mark_failed());
        assert_eq!(data.copy_action(true), CopyAction::AlreadyUsed);
    }

    #[test]
    fn capture_resolves_each_live_output_without_substituting_another() {
        let outputs = ["DP-1", "HDMI-A-1"];
        assert_eq!(live_output(Some(&"DP-1"), &outputs), Some(&"DP-1"));
        assert_eq!(live_output(Some(&"HDMI-A-1"), &outputs), Some(&"HDMI-A-1"));
        assert_eq!(live_output(Some(&"DP-2"), &outputs), None);
        assert_eq!(live_output(None, &outputs), None);
    }

    #[test]
    fn copy_with_damage_announces_the_whole_frame() {
        assert_eq!(full_damage(64, 32), (0, 0, 64, 32));
    }

    #[test]
    fn dead_queued_frames_are_skipped() {
        // Frame handles are ids with a liveness flag; `serve`/`fail` filter with `is_alive()`.
        let pending = vec![(1u8, true), (2, false), (3, true)];
        let live = live_pending(pending, |frame: &(u8, bool)| frame.1);
        assert_eq!(live.iter().map(|frame| frame.0).collect::<Vec<_>>(), [1, 3]);
    }

    #[test]
    fn a_normal_frame_still_serves_pixels() {
        let data = FrameData::new(2, 1, false);
        assert_eq!(data.copy_action(false), CopyAction::Queue);
        assert!(!data.failed.load(Ordering::Relaxed));
        let src = [30, 20, 10, 0, 60, 50, 40, 0];
        assert_eq!(
            xrgb_rows(&src, 2, 1, false),
            Some(vec![10, 20, 30, 0xff, 40, 50, 60, 0xff])
        );
    }

    /// A dmabuf stand-in: a real fd whose inode is unique per call. The file is unlinked at once,
    /// so only the open descriptor keeps it alive.
    fn test_buffer(tag: &str) -> DmabufFrame {
        static SEQUENCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "flamewm-export-test-{}-{sequence}-{tag}",
            std::process::id()
        ));
        let file = std::fs::File::create(&path).expect("create test buffer");
        // Sized to its 16-byte rows by 2 rows, as a real dmabuf of this geometry would be.
        file.set_len(32).expect("size test buffer");
        std::fs::remove_file(&path).expect("unlink test buffer");
        DmabufFrame {
            fd: OwnedFd::from(file),
            width: 4,
            height: 2,
            stride: 16,
            modifier: 0,
            lease: None,
        }
    }

    /// A test buffer whose fd is `size` bytes, whatever its geometry claims.
    fn test_buffer_of_size(tag: &str, size: u64) -> DmabufFrame {
        let frame = test_buffer(tag);
        std::fs::File::from(frame.fd.try_clone().expect("dup"))
            .set_len(size)
            .expect("resize test buffer");
        frame
    }

    #[test]
    fn publish_refuses_a_buffer_smaller_than_its_geometry() {
        let mut export = export_with_output();
        let short = test_buffer_of_size("short", 31);
        assert!(export.publish("DP-1", 0, short, &[]).is_err());
        assert!(export.next_dmabuf().is_err(), "nothing was published");
        assert_eq!(export.render_target("DP-1"), Some(0), "the slot stays free");
    }

    #[test]
    fn unregister_output_drops_its_ring_and_keeps_lent_frames_valid() {
        let mut export = export_with_output();
        export
            .publish("DP-1", 0, test_buffer("a"), &[])
            .expect("publish");
        let held = export.next_dmabuf().expect("lease");
        assert!(export.unregister_output("DP-1"));
        assert!(!export.unregister_output("DP-1"), "already gone");
        assert!(export.next_dmabuf().is_err(), "no output left to serve");
        assert!(export.next_dmabuf_for("DP-1").is_err());
        // The lent dup still names a live buffer, and releasing it after unplug is a no-op.
        assert!(fd_stat(&held.fd).is_some());
        export.release(held);
    }

    #[test]
    fn unregistering_the_primary_hands_primary_to_a_remaining_output() {
        let mut export = export_with_output();
        export.register_output("DP-2", 2);
        export
            .publish("DP-2", 0, test_buffer("b"), &[])
            .expect("publish on DP-2");
        assert!(export.unregister_output("DP-1"));
        let frame = export.next_dmabuf().expect("DP-2 is now primary");
        export.release(frame);
    }

    #[test]
    fn render_target_is_none_while_locked() {
        let mut export = export_with_output();
        export.set_locked(true);
        assert_eq!(export.render_target("DP-1"), None);
        export.set_locked(false);
        assert_eq!(export.render_target("DP-1"), Some(0));
    }

    #[test]
    fn per_output_source_serves_only_its_own_output() {
        let mut export = export_with_output();
        export.register_output("DP-2", 2);
        export
            .publish("DP-2", 0, test_buffer("c"), &[])
            .expect("publish on DP-2");
        let mut source = OutputFrameSource::new(&mut export, "DP-1");
        assert!(source.next_dmabuf().is_err(), "DP-1 has no frame");
        let mut source = OutputFrameSource::new(&mut export, "DP-2");
        let frame = source.next_dmabuf().expect("DP-2 frame");
        source.release(frame);
        assert_eq!(export.outputs["DP-2"].book.leases(0), 0);
    }

    fn export_with_output() -> DmabufExport {
        let mut export = DmabufExport::new(vec![FrameFormat::DmaBuf { modifier: 0 }]);
        export.register_output("DP-1", 2);
        export
    }

    #[test]
    fn export_serves_the_last_published_frame_and_releases_the_lease() {
        let mut export = export_with_output();
        assert!(export.next_dmabuf().is_err(), "nothing published yet");
        let slot = export.render_target("DP-1").expect("free slot");
        export
            .publish("DP-1", slot, test_buffer("a"), &[DamageRect::full(4, 2)])
            .expect("publish");
        assert_eq!(export.damage("DP-1"), [DamageRect::full(4, 2)]);
        let frame = export.next_dmabuf().expect("last frame");
        assert_eq!((frame.width, frame.height, frame.stride), (4, 2, 16));
        assert_eq!(export.outputs["DP-1"].book.leases(slot), 1);
        export.release(frame);
        assert_eq!(export.outputs["DP-1"].book.leases(slot), 0);
    }

    #[test]
    fn a_leased_buffer_is_not_overwritten_until_its_consumer_releases_it() {
        let mut export = export_with_output();
        export
            .publish("DP-1", 0, test_buffer("a"), &[])
            .expect("publish a");
        let held = export.next_dmabuf().expect("lease a");
        export
            .publish("DP-1", 1, test_buffer("b"), &[])
            .expect("publish b");
        assert!(
            export.publish("DP-1", 0, test_buffer("c"), &[]).is_err(),
            "slot 0 is leased by the consumer"
        );
        export.release(held);
        assert_eq!(export.render_target("DP-1"), Some(0));
    }

    #[test]
    fn a_locked_session_exports_nothing_and_drops_the_pre_lock_frame() {
        let mut export = export_with_output();
        export
            .publish("DP-1", 0, test_buffer("pre"), &[])
            .expect("publish before lock");
        export.set_locked(true);
        assert!(export.next_dmabuf().is_err(), "no export while locked");
        assert!(
            export
                .publish("DP-1", 1, test_buffer("locked"), &[])
                .is_err(),
            "no publish while locked"
        );
        export.set_locked(false);
        assert!(
            export.next_dmabuf().is_err(),
            "the pre-lock frame must not be served after unlock"
        );
    }

    #[test]
    fn an_empty_buffer_is_refused_before_it_reaches_the_ring() {
        let mut export = export_with_output();
        let mut empty = test_buffer("empty");
        empty.stride = 0;
        assert!(export.publish("DP-1", 0, empty, &[]).is_err());
        assert!(export.next_dmabuf().is_err());
    }
}
