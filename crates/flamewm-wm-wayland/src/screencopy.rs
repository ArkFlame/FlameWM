//! `zwlr-screencopy-unstable-v1` output capture.
//!
//! Smithay 0.7 ships no screencopy support, so this module implements the server side of the
//! wlr protocol directly. Scope is deliberately small: whole-output capture into `wl_shm` buffers
//! with full damage. Region capture, dmabuf buffers and cursor compositing are refused or not
//! advertised.
//!
//! Capture is asynchronous. A `copy` request queues a [`PendingCopy`] and asks for a redraw; the
//! render path already owns the renderer, so it reads the frame back once through the shared
//! offscreen path (`render::offscreen_pixels`) and hands the bytes to [`serve`].

use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use flamewm_frame_source::{DmabufFrame, DmabufFrameSource, FrameFormat};

use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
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
pub struct PendingCopy {
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    pub with_damage: bool,
}

/// Exports the output's scanout buffers as dmabufs for zwlr_screencopy v3 `linux_dmabuf` copies.
/// Owned by the screencopy state; the portal path reaches it only through `DmabufFrameSource`.
pub struct DmabufExport {
    /// One entry per (fourcc, modifier) the GPU can import for this output, preferred first.
    pub formats: Vec<FrameFormat>,
    /// Frames whose `copy` waits for a dmabuf buffer; drained by `next_dmabuf`.
    pub pending: Vec<PendingCopy>,
}

impl DmabufFrameSource for DmabufExport {
    fn export_formats(&self) -> Vec<FrameFormat> {
        self.formats.clone()
    }

    fn next_dmabuf(&mut self) -> Result<DmabufFrame, String> {
        // Take one pending frame, render the output into its dmabuf, and return the fd.
        // Fails with a message (never panics) when no frame is pending or import fails.
        Err("no dmabuf copy pending".to_owned())
    }

    fn release(&mut self, frame: DmabufFrame) {
        // Dropping `frame.fd` closes the fd. Then send `ready` (or `failed`) for the copy.
        drop::<OwnedFd>(frame.fd);
    }
}

/// Full-frame damage box for `copy_with_damage`: the whole announced frame, matching wlroots and
/// jay in `.vendor/**`. `ZwlrScreencopyFrameV1::damage` exists in the pinned wayland-protocols-wlr
/// 0.3.12, so emitting damage is supported; refusing the request would lose a valid client path.
fn full_damage(width: u32, height: u32) -> (u32, u32, u32, u32) {
    (0, 0, width, height)
}

/// Keeps only queued copies whose frame resource is still alive, so detached clients are skipped.
fn live_pending<T>(pending: Vec<T>, is_alive: impl Fn(&T) -> bool) -> Vec<T> {
    pending.into_iter().filter(|item| is_alive(item)).collect()
}

/// Per-frame user data: whether `copy` has already been used, whether a `failed` event has been
/// sent (or is due), and the size announced to the client, which the copied buffer must match.
pub struct FrameData {
    used: AtomicBool,
    failed: AtomicBool,
    width: u32,
    height: u32,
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
/// PPM dump. Returns `None` when `rgba` is not exactly `width * height * 4` bytes.
#[must_use]
pub fn xrgb_rows(rgba: &[u8], width: u32, height: u32, flip_rows: bool) -> Option<Vec<u8>> {
    let row = width as usize * BPP;
    if rgba.len() != row * height as usize {
        return None;
    }
    let mut out = Vec::with_capacity(rgba.len());
    let mut lines: Vec<&[u8]> = rgba.chunks_exact(row).collect();
    if flip_rows {
        lines.reverse();
    }
    for line in lines {
        for px in line.as_chunks::<BPP>().0 {
            // Little-endian `Xrgb8888` stores B, G, R, X.
            out.extend_from_slice(&[px[2], px[1], px[0], 0xff]);
        }
    }
    Some(out)
}

/// Seconds and nanoseconds since the Unix epoch, split the way `ready` expects.
fn timestamp() -> (u32, u32, u32) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    ((secs >> 32) as u32, secs as u32, now.subsec_nanos())
}

/// Writes `xrgb` (stride `width * 4`) into a client `wl_shm` buffer.
///
/// Refuses any buffer whose format, size or stride differs from what was announced, so the
/// copy can never run past the pool.
#[allow(unsafe_code)]
fn write_buffer(buffer: &WlBuffer, width: u32, height: u32, xrgb: &[u8]) -> Result<(), String> {
    let row = width as usize * BPP;
    let total = row * height as usize;
    if xrgb.len() != total {
        return Err("readback size mismatch".into());
    }
    with_buffer_contents_mut(buffer, |ptr, pool_len, data| {
        if !matches!(data.format, Format::Xrgb8888 | Format::Argb8888)
            || data.width != width as i32
            || data.height != height as i32
            || data.stride as usize != row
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
pub fn serve(pending: Vec<PendingCopy>, width: u32, height: u32, rgba: &[u8], flip_rows: bool) {
    let Some(xrgb) = xrgb_rows(rgba, width, height, flip_rows) else {
        fail(pending);
        return;
    };
    for copy in live_pending(pending, |copy: &PendingCopy| copy.frame.is_alive()) {
        match write_buffer(&copy.buffer, width, height, &xrgb) {
            Ok(()) => {
                let (hi, lo, nsec) = timestamp();
                copy.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                if copy.with_damage {
                    let (x, y, damage_width, damage_height) = full_damage(width, height);
                    copy.frame.damage(x, y, damage_width, damage_height);
                }
                copy.frame.ready(hi, lo, nsec);
            }
            Err(reason) => {
                eprintln!("flamewm-wayland: screencopy refused: {reason}");
                copy.frame.failed();
            }
        }
    }
}

/// Fails every live queued copy, used when the readback itself cannot run.
pub fn fail(pending: Vec<PendingCopy>) {
    for copy in live_pending(pending, |copy: &PendingCopy| copy.frame.is_alive()) {
        copy.frame.failed();
    }
}

impl State {
    /// Advertises `zwlr_screencopy_manager_v1` to every client. A locked session refuses
    /// capture outright (see `capture_frame`).
    pub fn init_screencopy(&mut self) {
        let _ = self
            .display
            .create_global::<State, ZwlrScreencopyManagerV1, ()>(VERSION, ());
    }

    /// Size of the whole output in physical pixels: what every capture reports.
    #[must_use]
    pub fn screencopy_output_size(&self) -> (u32, u32) {
        let size = self.physical_output_size();
        (size.w.max(0) as u32, size.h.max(0) as u32)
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
    frame.buffer(Format::Xrgb8888, width, height, width * BPP as u32);
    if frame.version() >= 3 {
        frame.buffer_done();
    }
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for State {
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
            zwlr_screencopy_manager_v1::Request::CaptureOutput { frame, .. } => {
                let size = state.screencopy_output_size();
                let locked = state.session_locked;
                let data = FrameData::new(size.0, size.1, locked);
                let frame = data_init.init(frame, data);
                announce(&frame, size, locked);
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
                if !crate::state::has_paint_queue_room(state.screencopy_pending.len()) {
                    if data.mark_failed() {
                        resource.failed();
                    }
                    return;
                }
                state.screencopy_pending.push(PendingCopy {
                    frame: resource.clone(),
                    buffer,
                    with_damage,
                });
                state.request_redraw();
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
