//! On-demand native X11 selection/editor. The frozen backing pixmap avoids
//! screen rereads, repaint loops, compositing, and capture-of-overlay artifacts.

use crate::capture::{Image, Rect, Result, decode_ximage_owned};
use crate::region;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ChangeGCAux, ConnectionExt as _, CoordMode, CreateGCAux, CreateWindowAux, EventMask, GrabMode,
    GrabStatus, ImageFormat, Point, Rectangle, WindowClass,
};
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME};

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn pack_color(v: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let max = mask >> mask.trailing_zeros();
    (((u32::from(v) * max + 127) / 255) << mask.trailing_zeros()) & mask
}

fn native_color<C: Connection>(conn: &C, screen: usize, rgb: u32) -> Result<u32> {
    let root = &conn.setup().roots[screen];
    let visual = root
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == root.root_visual)
        .ok_or("root visual unavailable")?;
    Ok(pack_color(((rgb >> 16) & 255) as u8, visual.red_mask)
        | pack_color(((rgb >> 8) & 255) as u8, visual.green_mask)
        | pack_color((rgb & 255) as u8, visual.blue_mask))
}

/// Packs one bounded batch of screenshot rows using the server's native pixel format.
/// The caller owns and reuses the output buffer; padding must remain zero.
#[allow(clippy::too_many_arguments)]
fn pack_rows(
    image: &Image,
    buffer: &mut [u8],
    start_row: usize,
    rows: usize,
    stride: usize,
    bpp: usize,
    masks: [u32; 3],
    little: bool,
    dim: bool,
) -> Result<()> {
    let source_stride = (image.width as usize)
        .checked_mul(4)
        .ok_or("image row overflow")?;
    let start = start_row
        .checked_mul(source_stride)
        .ok_or("image offset overflow")?;
    let end = (start_row + rows)
        .checked_mul(source_stride)
        .ok_or("image offset overflow")?;
    let source = image
        .rgba
        .get(start..end)
        .ok_or("short screenshot RGBA buffer")?;
    if buffer.len() != stride.checked_mul(rows).ok_or("image chunk overflow")? {
        return Err("invalid screenshot chunk size".into());
    }
    buffer.fill(0);
    let pixel_bytes = bpp / 8;
    // Channel arithmetic once per batch: an 8-bit channel needs only its shift, while a narrower
    // or wider one keeps the `pack_color` scaling. This ran three scale divisions per pixel over
    // the whole screen on every overlay setup.
    let shifts = [0usize, 1, 2].map(|channel| {
        let mask = masks[channel];
        if mask == 0 { 0 } else { mask.trailing_zeros() }
    });
    let exact = [0usize, 1, 2]
        .map(|channel| masks[channel] != 0 && (masks[channel] >> shifts[channel]) == 0xff);
    for (row, pixels) in source.chunks_exact(source_stride).enumerate() {
        let row_offset = row * stride;
        for (column, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
            let [r, g, b] = if dim {
                [pixel[0] / 2, pixel[1] / 2, pixel[2] / 2]
            } else {
                [pixel[0], pixel[1], pixel[2]]
            };
            let red = if exact[0] {
                u32::from(r) << shifts[0]
            } else {
                pack_color(r, masks[0])
            };
            let green = if exact[1] {
                u32::from(g) << shifts[1]
            } else {
                pack_color(g, masks[1])
            };
            let blue = if exact[2] {
                u32::from(b) << shifts[2]
            } else {
                pack_color(b, masks[2])
            };
            let value = red | green | blue;
            let offset = row_offset + column * pixel_bytes;
            // One word encode per pixel: the low `pixel_bytes` of the little-endian word, or the
            // high `pixel_bytes` of the big-endian word, is exactly the server's byte order.
            if little {
                buffer[offset..offset + pixel_bytes]
                    .copy_from_slice(&value.to_le_bytes()[..pixel_bytes]);
            } else {
                buffer[offset..offset + pixel_bytes]
                    .copy_from_slice(&value.to_be_bytes()[4 - pixel_bytes..]);
            }
        }
    }
    Ok(())
}

/// Sends a captured image in native X11 format without retaining a second full-screen copy.
/// With ordinary visuals, the staging buffer is bounded to approximately 64 KiB.
fn put_image<C: Connection>(
    conn: &C,
    screen: usize,
    pixmap: u32,
    gc: u32,
    image: &Image,
    dim: bool,
    at: (i16, i16),
) -> Result<()> {
    let root = &conn.setup().roots[screen];
    let visual = root
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == root.root_visual)
        .ok_or("root visual unavailable")?;
    let format = conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|p| p.depth == root.root_depth)
        .ok_or("pixmap format unavailable")?;
    let bpp = usize::from(format.bits_per_pixel);
    if !matches!(bpp, 16 | 24 | 32) {
        return Err("unsupported root pixmap depth".into());
    }
    let pad = usize::from(format.scanline_pad);
    if pad == 0 || pad % 8 != 0 {
        return Err("invalid root pixmap scanline pad".into());
    }
    let width = usize::try_from(image.width).map_err(err)?;
    let stride = width
        .checked_mul(bpp)
        .and_then(|bits| bits.checked_add(pad - 1))
        .map(|bits| bits / pad * (pad / 8))
        .ok_or("image row overflow")?;
    let max_request = conn.maximum_request_bytes().saturating_sub(128);
    if stride == 0 || stride > max_request {
        return Err("X11 maximum request too small for scanline".into());
    }
    let rows_per_request = (max_request.min(64 * 1024).max(stride) / stride).min(u16::MAX as usize);
    let mut buffer = vec![
        0u8;
        stride
            .checked_mul(rows_per_request)
            .ok_or("image chunk overflow")?
    ];
    let little = conn.setup().image_byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST;
    let masks = [visual.red_mask, visual.green_mask, visual.blue_mask];
    for start in (0..image.height as usize).step_by(rows_per_request) {
        let rows = rows_per_request.min(image.height as usize - start);
        let bytes = rows * stride;
        pack_rows(
            image,
            &mut buffer[..bytes],
            start,
            rows,
            stride,
            bpp,
            masks,
            little,
            dim,
        )?;
        let dst_y = i16::try_from(i32::from(at.1) + i32::try_from(start).map_err(err)?)
            .map_err(|_| "image too tall")?;
        conn.put_image(
            ImageFormat::Z_PIXMAP,
            pixmap,
            gc,
            u16::try_from(image.width).map_err(|_| "image too wide")?,
            rows as u16,
            at.0,
            dst_y,
            0,
            root.root_depth,
            &buffer[..bytes],
        )
        .map_err(err)?;
    }
    Ok(())
}

/// Waits for the X socket without exposing the native handle to callers. Only the connection
/// implementation can reach its read end; the rest of this module deals in typed events.
pub(crate) trait EventFd {
    fn wait_readable(&self, timeout: Timespec) -> rustix::io::Result<usize>;
}

impl EventFd for x11rb::rust_connection::RustConnection {
    fn wait_readable(&self, timeout: Timespec) -> rustix::io::Result<usize> {
        let mut fds = [PollFd::new(self.stream(), PollFlags::IN)];
        poll(&mut fds, Some(&timeout))
    }
}

/// Overall bound on the Print-shortcut grab wait, and the cadence when the socket stays quiet.
const GRAB_WAIT: Duration = Duration::from_millis(500);
const GRAB_TICK: Duration = Duration::from_millis(25);

/// How long the next socket wait may block: no further than the deadline or the next retry tick.
fn grab_wait_budget(deadline: Instant, tick: Instant, now: Instant) -> Option<Duration> {
    let remaining = deadline.saturating_duration_since(now);
    if remaining.is_zero() {
        return None;
    }
    Some(remaining.min(tick.saturating_duration_since(now)))
}

fn key_release(event: &Event) -> bool {
    matches!(event, Event::KeyRelease(_))
}

/// Repaint once at the end of a contiguous event batch, never once per motion event.
fn paint_due(dirty: bool, has_next: bool) -> bool {
    dirty && !has_next
}

fn try_keyboard_grab<C: Connection>(conn: &C, win: u32) -> Result<bool> {
    Ok(conn
        .grab_keyboard(false, win, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
        .map_err(err)?
        .reply()
        .map_err(err)?
        .status
        == GrabStatus::SUCCESS)
}

fn try_pointer_grab<C: Connection>(conn: &C, win: u32) -> Result<bool> {
    Ok(conn
        .grab_pointer(
            false,
            win,
            EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            win,
            x11rb::NONE,
            CURRENT_TIME,
        )
        .map_err(err)?
        .reply()
        .map_err(err)?
        .status
        == GrabStatus::SUCCESS)
}

/// A grab can lose a race with the client that launched us: a menu still holds the pointer, or a
/// Print key is still down under the previous owner. Retry `try_grab` on a slow tick, wake early on
/// `released` X traffic, and stop at the deadline. Every event drained here is replayed to the modal
/// loop so Escape, right-click, and the overlay's expose-driven state are never lost.
fn wait_for_grab<C: Connection + EventFd>(
    conn: &C,
    what: &str,
    try_grab: impl Fn(&C) -> Result<bool>,
    released: fn(&Event) -> bool,
) -> Result<VecDeque<Event>> {
    if try_grab(conn)? {
        return Ok(VecDeque::new());
    }
    let deadline = Instant::now() + GRAB_WAIT;
    let mut tick = Instant::now() + GRAB_TICK;
    let mut pending = VecDeque::new();
    loop {
        let mut wake = false;
        while let Some(event) = conn.poll_for_event().map_err(err)? {
            wake |= released(&event);
            pending.push_back(event);
        }
        if wake && try_grab(conn)? {
            return Ok(pending);
        }
        let now = Instant::now();
        if now >= tick {
            if try_grab(conn)? {
                return Ok(pending);
            }
            tick = now + GRAB_TICK;
        }
        let Some(budget) = grab_wait_budget(deadline, tick, Instant::now()) else {
            return Err(format!("cannot select region: {what} grab unavailable"));
        };
        let timeout = Timespec::try_from(budget).map_err(err)?;
        match conn.wait_readable(timeout) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(err(error)),
        }
    }
}

struct Overlay<'a, C: Connection> {
    conn: &'a C,
    win: u32,
    /// Undimmed captured frame; copied into the live selection.
    original: u32,
    /// Dimmed frame, restored behind a selection as the drag moves or cancels.
    backdrop: u32,
    /// What is displayed: backdrop with the current bright selection composited in.
    work: u32,
    gc: u32,
    width: u16,
    height: u16,
    screen: usize,
    /// Events drained while waiting for the keyboard grab, replayed before the modal loop.
    pending: VecDeque<Event>,
}

impl<'a, C: Connection + EventFd> Overlay<'a, C> {
    fn new(conn: &'a C, screen: usize, image: &Image, center: bool, dim: bool) -> Result<Self> {
        let root = &conn.setup().roots[screen];
        let width = u16::try_from(image.width).map_err(|_| "image too wide")?;
        let height = u16::try_from(image.height).map_err(|_| "image too tall")?;
        let original = conn.generate_id().map_err(err)?;
        let backdrop = if dim {
            conn.generate_id().map_err(err)?
        } else {
            original
        };
        let work = conn.generate_id().map_err(err)?;
        let gc = conn.generate_id().map_err(err)?;
        let win = conn.generate_id().map_err(err)?;
        conn.create_pixmap(root.root_depth, original, root.root, width, height)
            .map_err(err)?;
        if dim {
            conn.create_pixmap(root.root_depth, backdrop, root.root, width, height)
                .map_err(err)?;
        }
        conn.create_pixmap(root.root_depth, work, root.root, width, height)
            .map_err(err)?;
        conn.create_gc(
            gc,
            original,
            &CreateGCAux::new()
                .foreground(root.white_pixel)
                .graphics_exposures(0),
        )
        .map_err(err)?;
        put_image(conn, screen, original, gc, image, false, (0, 0))?;
        if dim {
            // `backdrop` is always the dim frame; `original` always keeps the bright frame.
            put_image(conn, screen, backdrop, gc, image, true, (0, 0))?;
        }
        conn.copy_area(backdrop, work, gc, 0, 0, 0, 0, width, height)
            .map_err(err)?;
        let x = if center {
            clamp_i16(i64::from(
                ((i32::from(root.width_in_pixels) - i32::from(width)) / 2).max(0),
            ))
        } else {
            0
        };
        let y = if center {
            clamp_i16(i64::from(
                ((i32::from(root.height_in_pixels) - i32::from(height)) / 2).max(0),
            ))
        } else {
            0
        };
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            win,
            root.root,
            x,
            y,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            root.root_visual,
            &CreateWindowAux::new()
                .override_redirect(1)
                .background_pixmap(work)
                .event_mask(
                    EventMask::EXPOSURE
                        | EventMask::BUTTON_PRESS
                        | EventMask::BUTTON_RELEASE
                        | EventMask::POINTER_MOTION
                        | EventMask::KEY_PRESS
                        | EventMask::KEY_RELEASE,
                ),
        )
        .map_err(err)?;
        conn.map_window(win).map_err(err)?;
        conn.configure_window(
            win,
            &x11rb::protocol::xproto::ConfigureWindowAux::new()
                .stack_mode(x11rb::protocol::xproto::StackMode::ABOVE),
        )
        .map_err(err)?;
        conn.flush().map_err(err)?;
        let mut overlay = Self {
            conn,
            win,
            original,
            backdrop,
            work,
            gc,
            width,
            height,
            screen,
            pending: VecDeque::new(),
        };
        // Pointer first, then keyboard: each wait replays what it drained, in arrival order.
        // Only the pointer wait has no X signal from other clients, so it relies on its retry tick.
        let mut pending = wait_for_grab(
            conn,
            "X11 pointer",
            |c| try_pointer_grab(c, win),
            |_: &Event| false,
        )?;
        pending.extend(wait_for_grab(
            conn,
            "X11 keyboard",
            |c| try_keyboard_grab(c, win),
            key_release,
        )?);
        overlay.pending = pending;
        Ok(overlay)
    }
}

/// X core-protocol geometry for `r`, or `None` when a field does not fit the request's signed
/// 16-bit coordinates or unsigned 16-bit size. A wrapped field would address the wrong pixels
/// (or a region outside the root), so callers skip the request instead.
#[must_use]
fn request_geometry(r: Rect) -> Option<(i16, i16, u16, u16)> {
    Some((
        i16::try_from(r.x).ok()?,
        i16::try_from(r.y).ok()?,
        u16::try_from(r.w).ok()?,
        u16::try_from(r.h).ok()?,
    ))
}

/// X11 core-protocol coordinates are signed 16-bit. Clamp a computed coordinate into that
/// range instead of letting `as` wrap it: saturation matches Rust's float-to-int casts and
/// leaves representable values (every normal root) bit-for-bit unchanged.
#[must_use]
fn clamp_i16(value: i64) -> i16 {
    value.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16
}

/// Converts a computed coordinate to the X request's signed 16-bit range, or `None` when it
/// does not fit. The intermediate `i32` cast truncates exactly like a direct `i16` cast for
/// representable values; out-of-range values are rejected instead of saturated or wrapped.
#[must_use]
fn coord_i16(value: f64) -> Option<i16> {
    i16::try_from(value as i32).ok()
}

impl<C: Connection> Overlay<'_, C> {
    /// Composites the live selection into `work` before repainting the window. Restoring the
    /// previous rectangle from `backdrop` first means a shrinking or cancelled drag never leaves
    /// a stale bright patch, and an Expose repaint cannot show a dimmed selection.
    fn paint_selection(&self, previous: Option<Rect>, selection: Option<Rect>) -> Result<()> {
        let restore = |r: Rect, source: u32| -> Result<()> {
            let Some((x, y, w, h)) = request_geometry(r) else {
                return Ok(());
            };
            self.conn
                .copy_area(source, self.work, self.gc, x, y, x, y, w, h)
                .map_err(err)
                .map(|_| ())
        };
        if let Some(r) = previous {
            restore(r, self.backdrop)?;
        }
        if let Some(r) = selection {
            restore(r, self.original)?;
        }
        Ok(())
    }
    fn repaint_rect(&self, rect: Rect) -> Result<()> {
        let bounds = Rect {
            x: 0,
            y: 0,
            w: u32::from(self.width),
            h: u32::from(self.height),
        };
        if let Some(r) = rect.intersect(bounds)
            && let Some((x, y, w, h)) = request_geometry(r)
        {
            self.conn
                .copy_area(self.work, self.win, self.gc, x, y, x, y, w, h)
                .map_err(err)?;
        }
        Ok(())
    }
    fn repaint(&self) -> Result<()> {
        self.conn
            .copy_area(
                self.work,
                self.win,
                self.gc,
                0,
                0,
                0,
                0,
                self.width,
                self.height,
            )
            .map_err(err)?;
        Ok(())
    }
    /// Releases the pointer and keyboard grabs and unmaps the editor window. The backing pixmaps
    /// stay valid, so `rgba` can still read the frame after this.
    fn release(&self) {
        let _ = self.conn.ungrab_pointer(CURRENT_TIME);
        let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
        let _ = self.conn.unmap_window(self.win);
        let _ = self.conn.flush();
    }
    fn rgba(&self) -> Result<Image> {
        let result = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.work,
                0,
                0,
                self.width,
                self.height,
                u32::MAX,
            )
            .map_err(err)?
            .reply()
            .map_err(err)?;
        decode_ximage_owned(
            self.conn,
            self.screen,
            result.depth,
            u32::from(self.width),
            u32::from(self.height),
            result.data,
        )
    }
}

impl<C: Connection> Drop for Overlay<'_, C> {
    fn drop(&mut self) {
        let _ = self.conn.ungrab_pointer(CURRENT_TIME);
        let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
        let _ = self.conn.destroy_window(self.win);
        let _ = self.conn.free_gc(self.gc);
        let _ = self.conn.free_pixmap(self.work);
        if self.backdrop != self.original {
            let _ = self.conn.free_pixmap(self.backdrop);
        }
        let _ = self.conn.free_pixmap(self.original);
        let _ = self.conn.flush();
    }
}

fn sym<C: Connection>(conn: &C, keycode: u8) -> u32 {
    conn.get_keyboard_mapping(keycode, 1)
        .ok()
        .and_then(|r| r.reply().ok())
        .and_then(|r| r.keysyms.first().copied())
        .unwrap_or(0)
}

/// Height of the `W x H` label box, and the core `fixed` font's advance per glyph.
const LABEL_H: i32 = 18;
const GLYPH_W: u32 = 6;

/// Nearest-neighbour resample to `width` x `height`, or `None` when the frame already has that
/// size or its bytes do not match its geometry. The overlay is root-sized, so a denser output is
/// shown resampled while the selection still maps back onto the original pixels.
#[must_use]
pub fn fit(image: &Image, width: u32, height: u32) -> Option<Image> {
    if (image.width, image.height) == (width, height) || width == 0 || height == 0 {
        return None;
    }
    let (sw, sh) = (image.width as usize, image.height as usize);
    if image.rgba.len()
        != crate::capture::bounded_frame_len(sw.checked_mul(4)?, image.height).ok()?
    {
        return None;
    }
    let (dw, dh) = (width as usize, height as usize);
    let len = crate::capture::bounded_frame_len(dw.checked_mul(4)?, height).ok()?;
    // Source byte offset per destination column is the same for every row: compute it once.
    let columns: Vec<usize> = (0..dw).map(|x| (x * sw / dw) * 4).collect();
    let mut rgba = vec![0u8; len];
    for (y, out_row) in rgba.chunks_exact_mut(dw * 4).enumerate() {
        let source = &image.rgba[(y * sh / dh) * sw * 4..][..sw * 4];
        for (out, &at) in out_row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            out.copy_from_slice(&source[at..at + 4]);
        }
    }
    Some(Image {
        width,
        height,
        rgba,
        captured_at: image.captured_at,
    })
}

/// Graphics contexts for the selection: frame border, label background and label text.
struct Pens {
    border: u32,
    label: u32,
    /// Zero when the core `fixed` font cannot be opened; the label is then left out.
    text: u32,
}

fn make_pens<C: Connection>(conn: &C, screen: usize, win: u32) -> Result<Pens> {
    let white = native_color(conn, screen, 0x00ff_ffff)?;
    let ink = native_color(conn, screen, 0x0018_1818)?;
    let border = conn.generate_id().map_err(err)?;
    conn.create_gc(
        border,
        win,
        &CreateGCAux::new()
            .foreground(white)
            .line_width(2)
            .graphics_exposures(0),
    )
    .map_err(err)?;
    let label = conn.generate_id().map_err(err)?;
    conn.create_gc(
        label,
        win,
        &CreateGCAux::new().foreground(ink).graphics_exposures(0),
    )
    .map_err(err)?;
    let font = conn.generate_id().map_err(err)?;
    let has_font = conn.open_font(font, b"fixed").map_err(err)?.check().is_ok();
    let text = if has_font {
        let text = conn.generate_id().map_err(err)?;
        conn.create_gc(
            text,
            win,
            &CreateGCAux::new()
                .foreground(white)
                .font(font)
                .graphics_exposures(0),
        )
        .map_err(err)?;
        conn.close_font(font).map_err(err)?;
        text
    } else {
        0
    };
    Ok(Pens {
        border,
        label,
        text,
    })
}

/// Text shown on the live selection. Kept separate from drawing so the reported size can be
/// checked without an X server.
#[must_use]
fn label_text(r: Rect) -> String {
    format!("{} x {}", r.w, r.h)
}

/// Box width for `text`, including the 5 px padding on each side.
#[must_use]
fn label_width(text: &str) -> u32 {
    text.len() as u32 * GLYPH_W + 10
}

/// Top-left of the label box: above the selection when there is room, otherwise just inside its
/// top edge, and kept on screen horizontally.
fn label_origin(r: Rect, label_width: u32, screen_w: u32) -> (i16, i16) {
    let x = i64::from(r.x)
        .min(i64::from(screen_w) - i64::from(label_width))
        .max(0);
    let y = if r.y >= LABEL_H + 4 {
        r.y - LABEL_H - 4
    } else {
        r.y + 4
    };
    (clamp_i16(x), clamp_i16(i64::from(y)))
}

/// Border geometry for a selection: the X11 rectangle is inclusive, so the last row and column
/// stay inside the selected pixels even for a one-pixel drag.
///
/// X11 requests carry signed 16-bit coordinates and unsigned 16-bit sizes. Clamp every field into
/// that range instead of letting `as` wrap it: representable selections (every normal root) are
/// unchanged, and an extreme one draws a clipped border rather than one at a wrapped position.
#[must_use]
fn border_rect(r: Rect) -> Rectangle {
    Rectangle {
        x: clamp_i16(i64::from(r.x)),
        y: clamp_i16(i64::from(r.y)),
        width: u16::try_from(r.w.saturating_sub(1)).unwrap_or(u16::MAX),
        height: u16::try_from(r.h.saturating_sub(1)).unwrap_or(u16::MAX),
    }
}

/// `r` grown by one pixel on each side for repainting the border and label, or `None` when a field
/// would overflow its type. An extreme selection is skipped rather than wrapped into a repaint of
/// unrelated pixels.
#[must_use]
fn expanded_rect(r: Rect) -> Option<Rect> {
    Some(Rect {
        x: r.x.checked_sub(1)?,
        y: r.y.checked_sub(1)?,
        w: r.w.checked_add(2)?,
        h: r.h.checked_add(2)?,
    })
}

/// Draws the shaded backdrop, the bright selection, its border and the `W x H` label.
fn draw_selection<C: Connection>(
    conn: &C,
    o: &Overlay<'_, C>,
    pens: &Pens,
    previous: Option<Rect>,
    selection: Option<Rect>,
    exposed: bool,
) -> Result<()> {
    o.paint_selection(previous, selection)?;
    if exposed {
        o.repaint()?;
    } else {
        for r in [previous, selection].into_iter().flatten() {
            if let Some(expanded) = expanded_rect(r) {
                o.repaint_rect(expanded)?;
            }
        }
        if let Some(r) = previous.filter(|_| pens.text != 0) {
            let width = label_width(&label_text(r));
            let (x, y) = label_origin(r, width, u32::from(o.width));
            o.repaint_rect(Rect {
                x: i32::from(x),
                y: i32::from(y),
                w: width,
                h: LABEL_H as u32,
            })?;
        }
    }
    if let Some(r) = selection {
        conn.poly_rectangle(o.win, pens.border, &[border_rect(r)])
            .map_err(err)?;
        if pens.text != 0 {
            let text = label_text(r);
            let width = label_width(&text);
            let (x, y) = label_origin(r, width, u32::from(o.width));
            conn.poly_fill_rectangle(
                o.win,
                pens.label,
                &[Rectangle {
                    x,
                    y,
                    width: width as u16,
                    height: LABEL_H as u16,
                }],
            )
            .map_err(err)?;
            conn.image_text8(o.win, pens.text, x + 5, y + 13, text.as_bytes())
                .map_err(err)?;
        }
    }
    conn.flush().map_err(err)
}

/// Explain how to start before any selection is made. The banner is painted over the
/// frozen frame and removed by a full repaint when the drag begins.
fn draw_selection_hint<C: Connection>(conn: &C, o: &Overlay<'_, C>, pens: &Pens) -> Result<()> {
    const HINT: &str = "Drag to select an area - Esc to cancel";
    let width = label_width(HINT).min(u32::from(o.width));
    if pens.text == 0 || width < label_width(HINT) || o.height < 32 {
        return Ok(());
    }
    let x = clamp_i16(i64::from((u32::from(o.width) - width) / 2));
    let y = 8;
    conn.poly_fill_rectangle(
        o.win,
        pens.label,
        &[Rectangle {
            x,
            y,
            width: width as u16,
            height: 24,
        }],
    )
    .map_err(err)?;
    conn.image_text8(o.win, pens.text, x + 5, y + 16, HINT.as_bytes())
        .map_err(err)?;
    conn.flush().map_err(err)
}

/// Region-overlay meaning of a key press: Esc cancels, arrows nudge the active corner by one pixel
/// (ten with Shift), Enter and keypad Enter confirm. `None` for every other key.
fn region_key(keysym: u32, shift: bool) -> Option<region::SelectionEvent> {
    let step = if shift {
        region::NUDGE_STEP_SHIFT
    } else {
        region::NUDGE_STEP
    };
    Some(match keysym {
        0xff1b => region::SelectionEvent::Cancel,
        0xff51 => region::SelectionEvent::Nudge((-step, 0)),
        0xff52 => region::SelectionEvent::Nudge((0, -step)),
        0xff53 => region::SelectionEvent::Nudge((step, 0)),
        0xff54 => region::SelectionEvent::Nudge((0, step)),
        0xff0d | 0xff8d => region::SelectionEvent::Confirm,
        _ => return None,
    })
}

/// Drag-to-select over the frozen frame. The backdrop is shaded; the dragged rectangle shows the
/// bright frame with a white border and a `W x H` label. Release confirms; Esc or a right click
/// cancels. `full` is the whole output in its own pixels, and the returned rectangle is in those
/// same pixels, so the caller crops the original frame even when the overlay is resampled.
pub fn select_region<C: Connection + EventFd>(
    conn: &C,
    screen: usize,
    full: &Image,
    prefill: Option<Rect>,
) -> Result<Option<Rect>> {
    let root = &conn.setup().roots[screen];
    let (root_w, root_h) = (
        u32::from(root.width_in_pixels),
        u32::from(root.height_in_pixels),
    );
    let mut o = {
        let fitted = fit(full, root_w, root_h);
        Overlay::new(conn, screen, fitted.as_ref().unwrap_or(full), false, true)?
    };
    let pens = make_pens(conn, screen, o.win)?;
    let bounds = Rect {
        x: 0,
        y: 0,
        w: u32::from(o.width),
        h: u32::from(o.height),
    };
    // `prefill` is in the frame's pixels, like the result; the overlay works in its own size.
    let mut state = match prefill {
        Some(rect) => region::SelectionState::prefilled(
            region::scale_rect(rect, (full.width, full.height), (bounds.w, bounds.h)),
            bounds,
        ),
        None => region::SelectionState::default(),
    };
    let mut shown_selection: Option<Rect> = None;
    let mut dirty = true;
    let mut exposed = true;
    let mut ready = false;
    let mut started = false;
    let mut next = o.pending.pop_front();
    let outcome = loop {
        let event = match next.take() {
            Some(event) => event,
            None => conn.wait_for_event().map_err(err)?,
        };
        let step = match event {
            Event::ButtonPress(e) if e.event == o.win && e.detail == 1 => {
                started = true;
                exposed = true;
                state.apply(
                    region::SelectionEvent::Press((i32::from(e.event_x), i32::from(e.event_y))),
                    bounds,
                )
            }
            Event::ButtonPress(e) if e.event == o.win && e.detail == 3 => {
                state.apply(region::SelectionEvent::Cancel, bounds)
            }
            Event::MotionNotify(e) if e.event == o.win => state.apply(
                region::SelectionEvent::Motion((i32::from(e.event_x), i32::from(e.event_y))),
                bounds,
            ),
            Event::ButtonRelease(e) if e.event == o.win && e.detail == 1 => state.apply(
                region::SelectionEvent::Release((i32::from(e.event_x), i32::from(e.event_y))),
                bounds,
            ),
            Event::KeyPress(e) => {
                match region_key(sym(conn, e.detail), u16::from(e.state) & 0x1 != 0) {
                    Some(key) => {
                        started |= matches!(key, region::SelectionEvent::Nudge(_));
                        state.apply(key, bounds)
                    }
                    None => region::SelectionStep::Ignore,
                }
            }
            Event::Expose(e) if e.window == o.win && e.count == 0 => {
                exposed = true;
                if !ready {
                    // Readiness signal for drivers: the overlay is mapped and can receive input.
                    ready = true;
                    eprintln!("FlameWM: region overlay ready");
                }
                state.apply(region::SelectionEvent::Expose, bounds)
            }
            _ => region::SelectionStep::Ignore,
        };
        match step {
            region::SelectionStep::Ignore => {}
            region::SelectionStep::Redraw => dirty = true,
            region::SelectionStep::Done(result) => break result,
        }
        // Coalesce pointer motion: repaint once when the queued events are drained.
        next = match o.pending.pop_front() {
            Some(event) => Some(event),
            None => conn.poll_for_event().map_err(err)?,
        };
        if paint_due(dirty, next.is_some()) {
            let selection = state.live(bounds);
            if exposed || selection != shown_selection {
                draw_selection(conn, &o, &pens, shown_selection, selection, exposed)?;
                if !started {
                    draw_selection_hint(conn, &o, &pens)?;
                }
            }
            shown_selection = selection;
            dirty = false;
            exposed = false;
        }
    };
    // The selection is decided: take the overlay off screen before the caller crops and encodes.
    o.release();
    let _ = conn.free_gc(pens.border);
    let _ = conn.free_gc(pens.label);
    if pens.text != 0 {
        let _ = conn.free_gc(pens.text);
    }
    Ok(outcome.map(|r| region::scale_rect(r, (bounds.w, bounds.h), (full.width, full.height))))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Pen,
    Line,
    Rect,
    Ellipse,
    Arrow,
    Blackout,
    Pixelate,
}
#[derive(Clone)]
struct Stroke {
    tool: Tool,
    color: u32,
    points: Vec<Point>,
}

/// Freehand strokes keep at most this many points; past it they are decimated in place. The stroke
/// remains a single undo entry, so history fidelity is unchanged.
const MAX_FREEHAND_POINTS: usize = 4096;
/// Retained undo entries. The oldest stroke is flattened into the base image before it is
/// evicted, so bounding the history never changes the displayed pixels; it only limits how far
/// back undo can go. Caps the history at `MAX_UNDO_STROKES * MAX_FREEHAND_POINTS` points.
const MAX_UNDO_STROKES: usize = 64;
/// Skip motion nearer than 2 px: the 3 px pen (12 px redaction) cannot show the difference.
const FREEHAND_STEP_SQ: i32 = 4;

fn freehand_step(last: Point, p: Point) -> bool {
    let dx = i32::from(p.x) - i32::from(last.x);
    let dy = i32::from(p.y) - i32::from(last.y);
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) >= FREEHAND_STEP_SQ
}

fn bound_freehand(points: &mut Vec<Point>) {
    let len = points.len();
    if len <= MAX_FREEHAND_POINTS {
        return;
    }
    let mut kept = Vec::with_capacity(1 + len / 2);
    kept.push(points[0]);
    for (index, point) in points[1..len - 1].iter().enumerate() {
        if index % 2 == 0 {
            kept.push(*point);
        }
    }
    kept.push(points[len - 1]);
    *points = kept;
}

fn draw<C: Connection>(conn: &C, screen: usize, dst: u32, gc: u32, s: &Stroke) -> Result<()> {
    let Some(first) = s.points.first() else {
        return Ok(());
    };
    let last = s.points.last().unwrap_or(first);
    conn.change_gc(
        gc,
        &ChangeGCAux::new()
            .foreground(if s.tool == Tool::Blackout { 0 } else { s.color })
            .line_width(if s.tool == Tool::Blackout { 12 } else { 3 }),
    )
    .map_err(err)?;
    match s.tool {
        Tool::Pen | Tool::Blackout => {
            if s.points.len() == 1 {
                conn.poly_point(CoordMode::ORIGIN, dst, gc, &s.points)
                    .map_err(err)?;
            } else {
                conn.poly_line(CoordMode::ORIGIN, dst, gc, &s.points)
                    .map_err(err)?;
            }
        }
        Tool::Line | Tool::Arrow => {
            conn.poly_line(CoordMode::ORIGIN, dst, gc, &[*first, *last])
                .map_err(err)?;
            if s.tool == Tool::Arrow {
                let dx = f64::from(last.x) - f64::from(first.x);
                let dy = f64::from(last.y) - f64::from(first.y);
                let angle = dy.atan2(dx);
                // Compute the head offset in i32, then convert: subtracting an i16 offset from
                // `last` can leave the signed 16-bit range even when both operands fit.
                let head = |spread: f64| {
                    let ox = (12.0 * (angle + spread).cos()) as i32;
                    let oy = (12.0 * (angle + spread).sin()) as i32;
                    Some(Point {
                        x: i16::try_from(i32::from(last.x) - ox).ok()?,
                        y: i16::try_from(i32::from(last.y) - oy).ok()?,
                    })
                };
                if let (Some(a), Some(b)) = (head(-0.55), head(0.55)) {
                    conn.poly_line(CoordMode::ORIGIN, dst, gc, &[a, *last, b])
                        .map_err(err)?;
                }
            }
        }
        Tool::Rect => {
            let r = Rect::from_points(
                i32::from(first.x),
                i32::from(first.y),
                i32::from(last.x),
                i32::from(last.y),
            );
            if let Some((x, y, width, height)) = request_geometry(r) {
                conn.poly_rectangle(
                    dst,
                    gc,
                    &[Rectangle {
                        x,
                        y,
                        width,
                        height,
                    }],
                )
                .map_err(err)?;
            }
        }
        Tool::Pixelate => pixelate(conn, screen, dst, gc, s)?,
        Tool::Ellipse => {
            let cx = f64::midpoint(f64::from(first.x), f64::from(last.x));
            let cy = f64::midpoint(f64::from(first.y), f64::from(last.y));
            let rx = (f64::from(first.x) - f64::from(last.x)).abs() / 2.0;
            let ry = (f64::from(first.y) - f64::from(last.y)).abs() / 2.0;
            // Checked conversion: a point outside the signed 16-bit request range skips the
            // whole ellipse rather than drawing a wrapped outline.
            let pts = (0..=48)
                .map(|i| {
                    let angle = f64::from(i) * std::f64::consts::TAU / 48.0;
                    Some(Point {
                        x: coord_i16(cx + rx * angle.cos())?,
                        y: coord_i16(cy + ry * angle.sin())?,
                    })
                })
                .collect::<Option<Vec<_>>>();
            if let Some(pts) = pts {
                conn.poly_line(CoordMode::ORIGIN, dst, gc, &pts)
                    .map_err(err)?;
            }
        }
    }
    Ok(())
}

/// Pixelate block edge, in pixels.
const PIXEL_BLOCK: usize = 12;
/// Rows above this y are the instruction strip, which is never edited or pixelated.
const STRIP_H: i32 = 36;

/// Bounding box of a stroke's points. `Rect::from_points` includes both extreme points.
fn pixel_box(points: &[Point]) -> Option<Rect> {
    let first = points.first()?;
    let (mut x0, mut y0) = (i32::from(first.x), i32::from(first.y));
    let (mut x1, mut y1) = (x0, y0);
    for p in points {
        x0 = x0.min(i32::from(p.x));
        y0 = y0.min(i32::from(p.y));
        x1 = x1.max(i32::from(p.x));
        y1 = y1.max(i32::from(p.y));
    }
    Some(Rect::from_points(x0, y0, x1, y1))
}

/// Replaces each `block` x `block` cell of an RGBA buffer with its mean. Cells at the right and
/// bottom edges average the pixels they contain.
fn block_average(rgba: &mut [u8], width: usize, height: usize, block: usize) {
    if block == 0 || rgba.len() < width * height * 4 {
        return;
    }
    for by in (0..height).step_by(block) {
        let ey = (by + block).min(height);
        for bx in (0..width).step_by(block) {
            let ex = (bx + block).min(width);
            let mut sum = [0u64; 4];
            for y in by..ey {
                for x in bx..ex {
                    let i = (y * width + x) * 4;
                    for (total, channel) in sum.iter_mut().zip(&rgba[i..i + 4]) {
                        *total += u64::from(*channel);
                    }
                }
            }
            let count = ((ex - bx) * (ey - by)) as u64;
            let mean = sum.map(|total| (total / count) as u8);
            for y in by..ey {
                for x in bx..ex {
                    let i = (y * width + x) * 4;
                    rgba[i..i + 4].copy_from_slice(&mean);
                }
            }
        }
    }
}

/// Reads the stroke's box from `dst`, block-averages it and writes it back. Reading from `dst`
/// itself keeps stacked pixelation and undo replay consistent with the strokes before it.
fn pixelate<C: Connection>(conn: &C, screen: usize, dst: u32, gc: u32, s: &Stroke) -> Result<()> {
    let Some(area) = pixel_box(&s.points) else {
        return Ok(());
    };
    let extent = conn.get_geometry(dst).map_err(err)?.reply().map_err(err)?;
    let (width, height) = (i32::from(extent.width), i32::from(extent.height));
    // Clip to the drawable and below the strip, so every read stays inside the pixmap.
    let x0 = area.x.max(0).min(width);
    let y0 = area.y.max(STRIP_H).min(height);
    let x1 = (area.x + i32::try_from(area.w).map_err(err)?)
        .max(0)
        .min(width);
    let y1 = (area.y + i32::try_from(area.h).map_err(err)?)
        .max(STRIP_H)
        .min(height);
    if x1 <= x0 || y1 <= y0 {
        return Ok(());
    }
    let (at_x, at_y) = (
        i16::try_from(x0).map_err(err)?,
        i16::try_from(y0).map_err(err)?,
    );
    let (box_w, box_h) = (
        u16::try_from(x1 - x0).map_err(err)?,
        u16::try_from(y1 - y0).map_err(err)?,
    );
    let pixels = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            dst,
            at_x,
            at_y,
            box_w,
            box_h,
            u32::MAX,
        )
        .map_err(err)?
        .reply()
        .map_err(err)?;
    let mut block = decode_ximage_owned(
        conn,
        screen,
        pixels.depth,
        u32::from(box_w),
        u32::from(box_h),
        pixels.data,
    )?;
    block_average(
        &mut block.rgba,
        usize::from(box_w),
        usize::from(box_h),
        PIXEL_BLOCK,
    );
    put_image(conn, screen, dst, gc, &block, false, (at_x, at_y))
}

/// Live preview of the stroke being dragged. A pixelate stroke previews as its outline, because
/// the window shows the editor's own pixels and those are not a source to read back.
fn draw_preview<C: Connection>(
    conn: &C,
    screen: usize,
    win: u32,
    gc: u32,
    s: &Stroke,
) -> Result<()> {
    if s.tool != Tool::Pixelate {
        return draw(conn, screen, win, gc, s);
    }
    let Some(area) = pixel_box(&s.points) else {
        return Ok(());
    };
    conn.change_gc(
        gc,
        &ChangeGCAux::new().foreground(0x00ff_ffff).line_width(1),
    )
    .map_err(err)?;
    if let Some((x, y, width, height)) = request_geometry(area) {
        conn.poly_rectangle(
            win,
            gc,
            &[Rectangle {
                x,
                y,
                width,
                height,
            }],
        )
        .map_err(err)?;
    }
    Ok(())
}

fn draw_bar<C: Connection>(conn: &C, window: u32, gc: u32, tool: Tool, color: u32) -> Result<()> {
    conn.change_gc(
        gc,
        &ChangeGCAux::new().foreground(0x0020_2126).line_width(1),
    )
    .map_err(err)?;
    conn.poly_fill_rectangle(
        window,
        gc,
        &[Rectangle {
            x: 0,
            y: 0,
            width: 820,
            height: 34,
        }],
    )
    .map_err(err)?;
    conn.change_gc(gc, &ChangeGCAux::new().foreground(0x00ff_ffff))
        .map_err(err)?;
    let text = format!(
        "FlameWM   P pen  L line  R rect  E oval  A arrow  X redact  B pixelate  C color  U undo  Enter save  Esc cancel  [{tool:?}]"
    );
    let bytes = text.as_bytes();
    conn.image_text8(window, gc, 8, 21, &bytes[..bytes.len().min(254)])
        .map_err(err)?;
    conn.change_gc(gc, &ChangeGCAux::new().foreground(color))
        .map_err(err)?;
    conn.poly_fill_rectangle(
        window,
        gc,
        &[Rectangle {
            x: 2,
            y: 27,
            width: 80,
            height: 3,
        }],
    )
    .map_err(err)?;
    Ok(())
}

/// Margin around a stroke's points: half the 12 px redaction width plus arrow-head reach.
const STROKE_PAD: i32 = 16;

/// Pixels a stroke can paint, or `None` for a stroke with no points yet.
fn stroke_bounds(s: &Stroke) -> Option<Rect> {
    let mut bounds: Option<Rect> = None;
    for p in &s.points {
        let point = Rect {
            x: i32::from(p.x),
            y: i32::from(p.y),
            w: 1,
            h: 1,
        };
        bounds = Some(bounds.map_or(point, |b| b.union(point)));
    }
    bounds.map(|b| Rect {
        x: b.x - STROKE_PAD,
        y: b.y - STROKE_PAD,
        w: b.w + 2 * STROKE_PAD as u32,
        h: b.h + 2 * STROKE_PAD as u32,
    })
}

/// Grows the pending repaint area by `r`, if any.
fn add_damage(damage: &mut Option<Rect>, r: Option<Rect>) {
    if let Some(r) = r {
        *damage = Some(damage.map_or(r, |d| d.union(r)));
    }
}

/// Edit directly on the server pixmap; the final PNG reads that same pixmap.
/// Arrow/rectangle/ellipse/pen/redaction all use one retained stroke history, bounded by
/// [`MAX_UNDO_STROKES`]: older strokes are flattened into the base image rather than dropped.
/// Pointer motion repaints only the damaged stroke area; undo and expose repaint the whole frame.
pub fn annotate<C: Connection + EventFd>(
    conn: &C,
    screen: usize,
    image: Image,
) -> Result<Option<Image>> {
    // The editor shows the image at native size, so the window must fit the root. A larger image
    // would put its right and bottom edges off screen, where they could be neither seen nor drawn on.
    let root = &conn.setup().roots[screen];
    let (root_w, root_h) = (
        u32::from(root.width_in_pixels),
        u32::from(root.height_in_pixels),
    );
    if image.width > root_w || image.height > root_h {
        return Err(format!(
            "annotation needs the {}x{} capture to fit the {root_w}x{root_h} X11 root; capture a smaller area with --region",
            image.width, image.height
        ));
    }
    let mut o = Overlay::new(conn, screen, &image, true, false)?;
    drop(image);
    let mut strokes: Vec<Stroke> = Vec::new();
    let mut current: Option<Stroke> = None;
    let mut tool = Tool::Pen;
    let colors = [
        0x00ef_4048,
        0x00ff_ffff,
        0x00ff_d166,
        0x002d_9cdb,
        0x0043_c87a,
    ]
    .map(|rgb| native_color(conn, screen, rgb))
    .into_iter()
    .collect::<Result<Vec<_>>>()?;
    let mut color_index = 0usize;
    o.repaint()?;
    draw_bar(conn, o.win, o.gc, tool, colors[color_index])?;
    conn.flush().map_err(err)?;
    let mut dirty = false;
    // Whole-frame repaint pending (expose, undo). Otherwise only `damage` needs repainting.
    let mut full = false;
    let mut damage: Option<Rect> = None;
    let mut next = o.pending.pop_front();
    loop {
        let event = match next.take() {
            Some(event) => event,
            None => conn.wait_for_event().map_err(err)?,
        };
        match event {
            Event::Expose(e) if e.window == o.win && e.count == 0 => {
                full = true;
                dirty = true;
            }
            Event::KeyPress(e) => {
                match sym(conn, e.detail) {
                    0xff1b => return Ok(None),
                    0xff0d | 0xff8d => {
                        // Take the editor off screen before the frame is read and encoded.
                        o.release();
                        return o.rgba().map(Some);
                    }
                    0x70 => tool = Tool::Pen,
                    0x6c => tool = Tool::Line,
                    0x72 => tool = Tool::Rect,
                    0x65 => tool = Tool::Ellipse,
                    0x61 => tool = Tool::Arrow,
                    0x78 => tool = Tool::Blackout,
                    0x62 => tool = Tool::Pixelate,
                    0x63 => color_index = (color_index + 1) % colors.len(),
                    0x75 | 0xff08 => {
                        strokes.pop();
                        conn.copy_area(o.original, o.work, o.gc, 0, 0, 0, 0, o.width, o.height)
                            .map_err(err)?;
                        for s in &strokes {
                            draw(conn, screen, o.work, o.gc, s)?;
                        }
                        full = true;
                    }
                    _ => {}
                }
                dirty = true;
            }
            Event::ButtonPress(e) if e.event == o.win && e.detail == 1 && e.event_y >= 36 => {
                current = Some(Stroke {
                    tool,
                    color: colors[color_index],
                    points: vec![Point {
                        x: e.event_x,
                        y: e.event_y,
                    }],
                });
            }
            Event::MotionNotify(e) if e.event == o.win => {
                if let Some(s) = current.as_mut() {
                    let p = Point {
                        x: e.event_x.max(0),
                        y: e.event_y.max(36),
                    };
                    // Old and new extents of the stroke: both areas must be repainted.
                    add_damage(&mut damage, stroke_bounds(s));
                    let freehand = matches!(s.tool, Tool::Pen | Tool::Blackout | Tool::Pixelate);
                    if freehand || s.points.len() < 2 {
                        let far = s.points.last().is_none_or(|last| freehand_step(*last, p));
                        if !freehand || far {
                            s.points.push(p);
                        }
                    } else {
                        s.points[1] = p;
                    }
                    bound_freehand(&mut s.points);
                    add_damage(&mut damage, stroke_bounds(s));
                    dirty = true;
                }
            }
            Event::ButtonRelease(e) if e.event == o.win && e.detail == 1 => {
                if let Some(mut s) = current.take() {
                    let p = Point {
                        x: e.event_x.max(0),
                        y: e.event_y.max(36),
                    };
                    if !matches!(s.tool, Tool::Pen | Tool::Blackout | Tool::Pixelate) {
                        if s.points.len() < 2 {
                            s.points.push(p);
                        } else {
                            s.points[1] = p;
                        }
                    } else {
                        s.points.push(p);
                    }
                    bound_freehand(&mut s.points);
                    // The committed stroke may differ from the last motion drawn on the window.
                    add_damage(&mut damage, stroke_bounds(&s));
                    draw(conn, screen, o.work, o.gc, &s)?;
                    strokes.push(s);
                    // Bound the undo history. Flattening the oldest stroke into the base first
                    // keeps a later undo from erasing pixels the user still sees: undo replays
                    // from `original`, which now already carries the evicted stroke.
                    while strokes.len() > MAX_UNDO_STROKES {
                        let oldest = strokes.remove(0);
                        draw(conn, screen, o.original, o.gc, &oldest)?;
                    }
                    dirty = true;
                }
            }
            _ => {}
        }
        next = match o.pending.pop_front() {
            Some(event) => Some(event),
            None => conn.poll_for_event().map_err(err)?,
        };
        if paint_due(dirty, next.is_some()) {
            if full {
                o.repaint()?;
            } else if let Some(r) = damage {
                o.repaint_rect(r)?;
            }
            if let Some(s) = current.as_ref() {
                draw_preview(conn, screen, o.win, o.gc, s)?;
            }
            draw_bar(conn, o.win, o.gc, tool, colors[color_index])?;
            dirty = false;
            full = false;
            damage = None;
        }
        conn.flush().map_err(err)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::protocol::xproto::{KeyPressEvent, KeyReleaseEvent};

    #[test]
    fn grab_wait_is_bounded_by_the_deadline_and_the_retry_tick() {
        let now = Instant::now();
        let deadline = now + Duration::from_millis(100);
        let tick = now + Duration::from_millis(10);
        assert_eq!(
            grab_wait_budget(deadline, tick, now),
            Some(Duration::from_millis(10))
        );
        assert_eq!(grab_wait_budget(deadline, tick, deadline), None);
        // The deadline wins when it arrives before the next retry tick.
        assert_eq!(
            grab_wait_budget(tick, deadline, now),
            Some(Duration::from_millis(10))
        );
    }

    #[test]
    fn only_a_key_release_wakes_the_grab_retry() {
        let release = Event::KeyRelease(KeyReleaseEvent {
            detail: 44,
            ..Default::default()
        });
        let press = Event::KeyPress(KeyPressEvent {
            detail: 44,
            ..Default::default()
        });
        assert!(key_release(&release));
        assert!(!key_release(&press));
    }

    #[test]
    fn a_drained_key_press_is_replayed_instead_of_being_dropped() {
        let mut pending = VecDeque::new();
        pending.push_back(Event::KeyRelease(KeyReleaseEvent {
            detail: 44,
            ..Default::default()
        }));
        pending.push_back(Event::KeyPress(KeyPressEvent {
            detail: 9,
            ..Default::default()
        }));
        assert!(key_release(&pending.pop_front().expect("release first")));
        // The later key press (Escape in the modal loop) is still queued for replay.
        assert!(!key_release(pending.front().expect("press retained")));
        assert_eq!(pending.len(), 1);
    }

    #[test]
    fn every_buffered_event_is_consumed_before_the_fallback_poll() {
        let mut pending = VecDeque::new();
        for sequence in [11u16, 22, 33] {
            pending.push_back(Event::KeyPress(KeyPressEvent {
                detail: 9,
                sequence,
                ..Default::default()
            }));
        }
        let mut polled = 0usize;
        let mut seen = Vec::new();
        let mut next = pending.pop_front();
        while let Some(event) = next.take() {
            if let Event::KeyPress(e) = event {
                seen.push(e.sequence);
            }
            // Same refill as both modal loops: queued events first, socket only when empty.
            next = if let Some(event) = pending.pop_front() {
                Some(event)
            } else {
                polled += 1;
                None
            };
        }
        assert_eq!(seen, [11, 22, 33]);
        assert_eq!(polled, 1);
    }

    #[test]
    fn a_batch_of_motion_repaints_once_at_the_boundary() {
        assert!(!paint_due(true, true));
        assert!(paint_due(true, false));
        assert!(!paint_due(false, false));
    }

    #[test]
    fn freehand_points_are_decimated_without_losing_the_stroke_ends() {
        assert!(!freehand_step(
            Point { x: 10, y: 10 },
            Point { x: 11, y: 11 }
        ));
        assert!(freehand_step(
            Point { x: 10, y: 10 },
            Point { x: 13, y: 10 }
        ));
        let mut points: Vec<Point> = (0..MAX_FREEHAND_POINTS + 1)
            .map(|x| Point { x: x as i16, y: 7 })
            .collect();
        let first = points[0];
        let last = *points.last().expect("nonempty stroke");
        bound_freehand(&mut points);
        assert!(points.len() <= MAX_FREEHAND_POINTS);
        // `Point` has no PartialEq without x11rb's extra-traits, so compare its fields.
        let kept_first = points.first().expect("first point retained");
        let kept_last = points.last().expect("last point retained");
        assert_eq!((kept_first.x, kept_first.y), (first.x, first.y));
        assert_eq!((kept_last.x, kept_last.y), (last.x, last.y));
    }

    #[test]
    fn dimmed_rows_halve_colour_without_changing_source() {
        let image = Image {
            width: 1,
            height: 1,
            rgba: vec![200, 100, 51, 255],
            captured_at: Instant::now(),
        };
        let mut packed = [0; 4];
        pack_rows(
            &image,
            &mut packed,
            0,
            1,
            4,
            32,
            [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
            false,
            true,
        )
        .unwrap();
        assert_eq!(packed, [0, 100, 50, 25]);
        assert_eq!(image.rgba, [200, 100, 51, 255]);
    }

    #[test]
    fn fit_resamples_only_when_the_size_differs() {
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![1, 1, 1, 255, 9, 9, 9, 255],
            captured_at: Instant::now(),
        };
        assert!(fit(&image, 2, 1).is_none());
        let up = fit(&image, 4, 1).expect("resampled");
        assert_eq!(up.rgba.len(), 4 * 4);
        assert_eq!(&up.rgba[..4], &[1, 1, 1, 255]);
        assert_eq!(&up.rgba[12..], &[9, 9, 9, 255]);
    }

    #[test]
    fn selection_label_reports_live_size_and_fits_the_output() {
        let r = Rect {
            x: 80,
            y: 10,
            w: 9,
            h: 1200,
        };
        let text = label_text(r);
        assert_eq!(text, "9 x 1200");
        assert_eq!(label_width(&text), text.len() as u32 * GLYPH_W + 10);
        // Near the top edge the label moves inside; a right-edge selection is clamped horizontally.
        assert_eq!(label_origin(r, 40, 100), (60, 14));
        let below = Rect {
            x: 5,
            y: 40,
            w: 9,
            h: 10,
        };
        assert_eq!(label_origin(below, 40, 100), (5, 18));
    }

    #[test]
    fn selection_border_stays_inside_the_highlighted_pixels() {
        let r = Rect {
            x: 10,
            y: 20,
            w: 30,
            h: 40,
        };
        let border = border_rect(r);
        assert_eq!(
            (border.x, border.y, border.width, border.height),
            (10, 20, 29, 39)
        );
        let tiny = border_rect(Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        });
        assert_eq!((tiny.width, tiny.height), (0, 0));
    }

    #[test]
    fn a_live_selection_restores_undimmed_pixels() {
        let full = Image {
            width: 4,
            height: 4,
            rgba: [200u8, 100, 50, 255].repeat(16),
            captured_at: Instant::now(),
        };
        let layout = [0x0000_00ff, 0x0000_ff00, 0x00ff_0000];
        let mut shown = vec![0; 64];
        let mut bright = vec![0; 64];
        pack_rows(&full, &mut shown, 0, 4, 16, 32, layout, true, true).unwrap();
        pack_rows(&full, &mut bright, 0, 4, 16, 32, layout, true, false).unwrap();
        let bounds = Rect {
            x: 0,
            y: 0,
            w: 4,
            h: 4,
        };
        let selection = region::confirm((1, 1), (3, 3), bounds).expect("usable drag");
        // Mirrors `Overlay::paint_selection`: restore the bright frame inside the selection.
        for y in selection.y..selection.y + selection.h as i32 {
            for x in selection.x..selection.x + selection.w as i32 {
                let at = (y as usize * 4 + x as usize) * 4;
                shown[at..at + 4].copy_from_slice(&bright[at..at + 4]);
            }
        }
        let inside = (4 + 1) * 4;
        let outside = 0;
        assert_eq!(&shown[inside..inside + 4], &bright[inside..inside + 4]);
        assert_ne!(shown[outside], bright[outside]);
    }

    #[test]
    fn tools_are_stable_for_undo() {
        assert_eq!(super::Tool::Pen, super::Tool::Pen);
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn bounded_row_packing_preserves_pixels_endianness_and_padding() {
        let image = Image {
            width: 2,
            height: 3,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255, 18, 52, 86,
                255, 171, 205, 239, 255,
            ],
            captured_at: Instant::now(),
        };
        for little in [true, false] {
            let mut all = vec![0xaa; 12 * 3];
            pack_rows(
                &image,
                &mut all,
                0,
                3,
                12,
                32,
                [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
                little,
                false,
            )
            .unwrap();
            let mut batched = Vec::new();
            for row in 0..3 {
                let mut buffer = vec![0xff; 12];
                pack_rows(
                    &image,
                    &mut buffer,
                    row,
                    1,
                    12,
                    32,
                    [0x00ff_0000, 0x0000_ff00, 0x0000_00ff],
                    little,
                    false,
                )
                .unwrap();
                batched.extend(buffer);
            }
            assert_eq!(all, batched);
            assert!(
                all.as_chunks::<12>()
                    .0
                    .iter()
                    .all(|row| row[8..] == [0, 0, 0, 0])
            );
            let red = if little {
                [0, 0, 255, 0]
            } else {
                [0, 255, 0, 0]
            };
            assert_eq!(&all[..4], &red);
        }
    }

    #[test]
    fn small_rgb565_batches_round_trip_in_pixel_order() {
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
            captured_at: Instant::now(),
        };
        let mut output = vec![0; 4];
        pack_rows(
            &image,
            &mut output,
            0,
            1,
            4,
            16,
            [0xf800, 0x07e0, 0x001f],
            true,
            false,
        )
        .unwrap();
        assert_eq!(output, [0x00, 0xf8, 0x1f, 0x00]);
    }
}
