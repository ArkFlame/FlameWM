//! X11 root capture and pixel-format conversion. The server supplies the visual masks;
//! assuming BGRA would silently corrupt 16-bit and big-endian desktops.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use x11rb::connection::Connection;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shm::ConnectionExt as _;
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, ImageFormat, ImageOrder, Window};

pub type Result<T> = std::result::Result<T, String>;

/// Backend-neutral capture boundary. A future Wayland screencopy implementation can
/// produce the same root-relative RGBA image without changing selection or export.
pub trait Capture {
    fn capture(&self, rect: Rect) -> Result<Image>;
}

pub struct X11Capture<'a, C: Connection> {
    conn: &'a C,
    screen: usize,
    shm: RefCell<ShmState>,
}

impl<'a, C: Connection> X11Capture<'a, C> {
    pub fn new(conn: &'a C, screen: usize) -> Self {
        Self {
            conn,
            screen,
            shm: RefCell::new(ShmState::default()),
        }
    }
}

impl<C: Connection> Capture for X11Capture<'_, C> {
    fn capture(&self, rect: Rect) -> Result<Image> {
        let mut shm = self.shm.borrow_mut();
        let image = grab_or_shm(self.conn, self.screen, rect, &mut shm);
        // The pixels are in our memory once the grab returns. The segment is screen-sized and would
        // otherwise stay attached through the interactive selection, so release it here.
        shm.release(self.conn);
        image
    }
}

impl<C: Connection> X11Capture<'_, C> {
    /// Ends the capture. `capture` already releases the MIT-SHM segment once its pixels are copied
    /// out, so this only detaches one a failed capture left behind.
    pub fn finish(self) {
        let mut shm = self.shm.into_inner();
        shm.release(self.conn);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn intersect(self, bounds: Self) -> Option<Self> {
        let x = i64::from(self.x).max(i64::from(bounds.x));
        let y = i64::from(self.y).max(i64::from(bounds.y));
        let r =
            (i64::from(self.x) + i64::from(self.w)).min(i64::from(bounds.x) + i64::from(bounds.w));
        let b =
            (i64::from(self.y) + i64::from(self.h)).min(i64::from(bounds.y) + i64::from(bounds.h));
        (r > x && b > y).then_some(Self {
            x: x as i32,
            y: y as i32,
            w: (r - x) as u32,
            h: (b - y) as u32,
        })
    }
    /// Smallest rectangle covering both `self` and `other`.
    pub fn union(self, other: Self) -> Self {
        let x0 = i64::from(self.x).min(i64::from(other.x));
        let y0 = i64::from(self.y).min(i64::from(other.y));
        let x1 =
            (i64::from(self.x) + i64::from(self.w)).max(i64::from(other.x) + i64::from(other.w));
        let y1 =
            (i64::from(self.y) + i64::from(self.h)).max(i64::from(other.y) + i64::from(other.h));
        Self {
            x: x0 as i32,
            y: y0 as i32,
            w: (x1 - x0) as u32,
            h: (y1 - y0) as u32,
        }
    }
    pub fn from_points(ax: i32, ay: i32, bx: i32, by: i32) -> Self {
        let x = ax.min(bx);
        let y = ay.min(by);
        Self {
            x,
            y,
            w: ax.abs_diff(bx).saturating_add(1),
            h: ay.abs_diff(by).saturating_add(1),
        }
    }
}

#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// When the grab completed (server reply received), before local pixel
    /// conversion. The recording writer compares this with its deadline to
    /// tell a frame grabbed in time but received late from a straddler.
    pub captured_at: Instant,
}

/// Limit one raw buffer to 128 MiB (enough for an 8K UHD RGBA frame).
pub fn bounded_frame_len(stride: usize, height: u32) -> Result<usize> {
    stride
        .checked_mul(height as usize)
        .filter(|&len| (1..=128 * 1024 * 1024).contains(&len))
        .ok_or_else(|| "capture exceeds the raw-frame size limit".into())
}

impl Image {
    /// Region selection already owns the full-screen capture. Compact into that
    /// same allocation rather than duplicating the selected pixels in another Vec.
    pub fn crop(mut self, rect: Rect) -> Result<Self> {
        let rect = rect
            .intersect(Rect {
                x: 0,
                y: 0,
                w: self.width,
                h: self.height,
            })
            .ok_or("selected region is outside the capture")?;
        let row_bytes = (rect.w as usize)
            .checked_mul(4)
            .ok_or("region row overflow")?;
        let bytes = row_bytes
            .checked_mul(rect.h as usize)
            .ok_or("region size overflow")?;
        let stride = (self.width as usize)
            .checked_mul(4)
            .ok_or("capture stride overflow")?;
        if self.rgba.len()
            != stride
                .checked_mul(self.height as usize)
                .ok_or("capture size overflow")?
        {
            return Err("invalid capture buffer length".into());
        }
        if rect.x == 0 && rect.y == 0 && rect.w == self.width && rect.h == self.height {
            return Ok(self);
        }
        for row in 0..rect.h as usize {
            let start = (rect.y as usize + row) * stride + rect.x as usize * 4;
            self.rgba
                .copy_within(start..start + row_bytes, row * row_bytes);
        }
        self.rgba.truncate(bytes);
        // The truncated buffer keeps the full frame's capacity; release it now, while the frame is
        // gone, instead of holding it through encoding and the clipboard hand-off.
        self.rgba.shrink_to_fit();
        self.width = rect.w;
        self.height = rect.h;
        Ok(self)
    }
    pub fn write_png(&self, output: impl Write) -> Result<()> {
        let stride = self.width.checked_mul(4).ok_or("PNG row overflow")? as usize;
        if self.rgba.len() != bounded_frame_len(stride, self.height)? {
            return Err("invalid capture buffer length".into());
        }
        // The encoder emits each chunk as several small writes; buffering keeps them off the file.
        let mut output = std::io::BufWriter::with_capacity(256 * 1024, output);
        let mut encoder = png::Encoder::new(&mut output, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // Save and copy wait on the encoder, so speed matters more than file size here.
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        let mut stream = writer.stream_writer().map_err(|e| e.to_string())?;
        stream.write_all(&self.rgba).map_err(|e| e.to_string())?;
        stream.finish().map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        output.flush().map_err(|e| e.to_string())
    }
}

/// Refresh in millihertz of the X11 root's primary output: the CRTC that output drives, then every
/// other CRTC in server order. A CRTC that is off, or whose mode is missing from the resources, is
/// skipped rather than failing the whole probe. `None` without an X11 server or any usable mode.
pub fn output_refresh_millihz() -> Option<i32> {
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let resources = conn
        .randr_get_screen_resources_current(root)
        .ok()?
        .reply()
        .ok()?;
    let primary_crtc = conn
        .randr_get_output_primary(root)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.output)
        .filter(|output| *output != 0)
        .and_then(|output| {
            conn.randr_get_output_info(output, x11rb::CURRENT_TIME)
                .ok()?
                .reply()
                .ok()
        })
        .map(|info| info.crtc)
        .filter(|crtc| *crtc != 0);
    for crtc in primary_crtc
        .into_iter()
        .chain(resources.crtcs.iter().copied())
    {
        let Some(info) = conn
            .randr_get_crtc_info(crtc, x11rb::CURRENT_TIME)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        else {
            continue;
        };
        if info.mode == 0 {
            continue;
        }
        let Some(mode) = resources.modes.iter().find(|mode| mode.id == info.mode) else {
            continue;
        };
        if let Some(millihz) = mode_refresh_millihz(mode) {
            return Some(millihz);
        }
    }
    None
}

/// xrandr's `mode_refresh`: dot clock over total pixels per frame, doubled for `INTERLACE` and
/// halved for `DOUBLE_SCAN` (`ModeFlag` values from x11rb-protocol 0.14 `randr.rs`). Computed as one
/// integer fraction so the halving and doubling lose no precision. `None` for a degenerate mode.
fn mode_refresh_millihz(mode: &randr::ModeInfo) -> Option<i32> {
    let pixels = u64::from(mode.htotal) * u64::from(mode.vtotal);
    if pixels == 0 || mode.dot_clock == 0 {
        return None;
    }
    let flags = u32::from(mode.mode_flags);
    let (numerator_scale, denominator_scale) = (
        if flags & u32::from(randr::ModeFlag::INTERLACE) != 0 {
            2
        } else {
            1
        },
        if flags & u32::from(randr::ModeFlag::DOUBLE_SCAN) != 0 {
            2
        } else {
            1
        },
    );
    let numerator = u64::from(mode.dot_clock) * 1000 * numerator_scale;
    let millihz = numerator / (pixels * denominator_scale);
    i32::try_from(millihz).ok().filter(|millihz| *millihz > 0)
}

/// Full X11 root: the `XWayland` root on a Wayland session, for callers without a window selection.
pub fn capture_root() -> Result<Image> {
    let (conn, screen) = x11rb::connect(None).map_err(|e| format!("X11 connection failed: {e}"))?;
    let rect = root_bounds(&conn, screen);
    X11Capture::new(&conn, screen).capture(rect)
}

pub fn root_bounds<C: Connection>(conn: &C, screen: usize) -> Rect {
    let root = &conn.setup().roots[screen];
    Rect {
        x: 0,
        y: 0,
        w: u32::from(root.width_in_pixels),
        h: u32::from(root.height_in_pixels),
    }
}

#[cfg(test)]
fn component(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    (((u64::from((value & mask) >> shift) * 255) + u64::from(max) / 2) / u64::from(max)) as u8
}

/// Per-channel scaling for masks wider than 8 bits, resolved once when [`Channels`] is built so the
/// per-pixel path is a single match instead of a comparison against the channel maximum.
#[derive(Clone, Copy)]
enum ChannelScale {
    /// Empty mask: the channel contributes nothing.
    Zero,
    /// 8-bit channel: only a shift after masking.
    EightBit { shift: u32 },
    /// Multiply-shift identity for 5- and 6-bit channels: `(value * mult + add) >> shift`.
    Shift { mult: u32, add: u32, shift: u32 },
    /// General scaling: `(value * 255 + half) / max`.
    Division { max: u64, half: u64 },
}

/// Per-channel extraction arithmetic for one visual, computed once per frame instead of once per
/// pixel: 8-bit channels need only a shift and mask, wider ones the precomputed scaling.
#[derive(Clone, Copy)]
struct Channels {
    masks: [u32; 3],
    shifts: [u32; 3],
    scales: [ChannelScale; 3],
}

impl Channels {
    fn new(masks: [u32; 3]) -> Self {
        let mut shifts = [0u32; 3];
        let mut scales = [ChannelScale::Zero; 3];
        for (index, &mask) in masks.iter().enumerate() {
            if mask != 0 {
                let shift = mask.trailing_zeros();
                let max = mask >> shift;
                shifts[index] = shift;
                scales[index] = match max {
                    0xff => ChannelScale::EightBit { shift },
                    31 => ChannelScale::Shift {
                        mult: 527,
                        add: 23,
                        shift: 6,
                    },
                    63 => ChannelScale::Shift {
                        mult: 259,
                        add: 33,
                        shift: 6,
                    },
                    max => ChannelScale::Division {
                        max: u64::from(max),
                        half: u64::from(max) / 2,
                    },
                };
            }
        }
        #[cfg(debug_assertions)]
        {
            for value in 0..=31u32 {
                debug_assert_eq!(
                    u64::from((value * 527 + 23) >> 6),
                    (u64::from(value) * 255 + 15) / 31,
                    "5-bit scaling identity failed for {value}"
                );
            }
            for value in 0..=63u32 {
                debug_assert_eq!(
                    u64::from((value * 259 + 33) >> 6),
                    (u64::from(value) * 255 + 31) / 63,
                    "6-bit scaling identity failed for {value}"
                );
            }
        }
        Self {
            masks,
            shifts,
            scales,
        }
    }

    fn pixel(&self, value: u32) -> [u8; 4] {
        [
            self.channel(value, 0),
            self.channel(value, 1),
            self.channel(value, 2),
            255,
        ]
    }

    fn channel(&self, value: u32, channel: usize) -> u8 {
        let mask = self.masks[channel];
        match self.scales[channel] {
            ChannelScale::Zero => 0,
            ChannelScale::EightBit { shift } => ((value & mask) >> shift) as u8,
            ChannelScale::Shift { mult, add, shift } => {
                let shifted = (value & mask) >> self.shifts[channel];
                ((shifted * mult + add) >> shift) as u8
            }
            ChannelScale::Division { max, half } => {
                let shifted = (value & mask) >> self.shifts[channel];
                ((u64::from(shifted) * 255 + half) / max) as u8
            }
        }
    }
}

/// Assembles and converts one row of pixels. `LITTLE` is a const so the byte
/// order branch is resolved at compile time rather than per pixel.
#[inline]
fn decode_row<const LITTLE: bool>(
    out_row: &mut [u8],
    src_row: &[u8],
    pixel_bytes: usize,
    channels: &Channels,
) {
    for (pixel, source) in out_row
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src_row.chunks_exact(pixel_bytes))
    {
        let value = if LITTLE {
            source
                .iter()
                .rev()
                .fold(0u32, |v, b| (v << 8) | u32::from(*b))
        } else {
            source.iter().fold(0u32, |v, b| (v << 8) | u32::from(*b))
        };
        pixel.copy_from_slice(&channels.pixel(value));
    }
}

/// Decodes `XImage` `ZPixmap` bytes, including native padding and 16/24/32 bpp.
pub fn decode_ximage<C: Connection>(
    conn: &C,
    screen: usize,
    depth: u8,
    width: u32,
    height: u32,
    data: &[u8],
) -> Result<Image> {
    let setup = conn.setup();
    let format = setup
        .pixmap_formats
        .iter()
        .find(|p| p.depth == depth)
        .ok_or("X11 pixel format unavailable")?;
    let bpp = usize::from(format.bits_per_pixel);
    if !matches!(bpp, 16 | 24 | 32) {
        return Err(format!("unsupported X11 pixel depth {depth}/{bpp}"));
    }
    let pad = usize::from(format.scanline_pad);
    if pad == 0 {
        return Err("invalid server scanline pad".into());
    }
    let stride = (width as usize)
        .checked_mul(bpp)
        .and_then(|bits| bits.checked_add(pad - 1))
        .map(|bits| bits / pad * pad / 8)
        .ok_or("image stride overflow")?;
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or("image size overflow")?;
    let total = stride
        .checked_mul(height as usize)
        .ok_or("image byte size overflow")?;
    if data.len() < total {
        return Err("short X11 image reply".into());
    }
    let visual = setup.roots[screen]
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == setup.roots[screen].root_visual)
        .ok_or("X11 root visual missing")?;
    let channels = Channels::new([visual.red_mask, visual.green_mask, visual.blue_mask]);
    let little = setup.image_byte_order == ImageOrder::LSB_FIRST;
    let pixel_bytes = bpp / 8;
    let mut rgba = vec![0u8; count.checked_mul(4).ok_or("capture too large")?];
    let row_len = width as usize * 4;
    let src_row_len = width as usize * pixel_bytes;
    for (row_index, row) in data.chunks_exact(stride).take(height as usize).enumerate() {
        let out_row = &mut rgba[row_index * row_len..][..row_len];
        let src_row = &row[..src_row_len];
        // The server byte order is fixed for the whole frame; pick the pixel
        // assembly once per row instead of branching on it for every pixel.
        if little {
            decode_row::<true>(out_row, src_row, pixel_bytes, &channels);
        } else {
            decode_row::<false>(out_row, src_row, pixel_bytes, &channels);
        }
    }
    Ok(Image {
        width,
        height,
        rgba,
        // No grab reply is in scope here; direct callers get construction time.
        // Grab paths restamp this to the reply-completion instant.
        captured_at: Instant::now(),
    })
}

/// BGRX bytes to opaque RGBA (and back), as one word operation.
#[inline]
pub(crate) fn swap_red_blue_opaque(pixel: [u8; 4]) -> [u8; 4] {
    let v = u32::from_le_bytes(pixel);
    ((v & 0x0000_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16) | 0xff00_0000).to_le_bytes()
}

/// Convert a tightly packed 32-bit X11 reply in place. The owned reply already
/// occupies four bytes per pixel, so allocating another full RGBA frame is unnecessary.
/// Non-32-bit or padded replies keep the general decoder below.
fn decode_32bpp_in_place(data: &mut [u8], masks: [u32; 3], little: bool) {
    // The usual XRGB8888 layout is a fixed byte swizzle, which vectorises.
    if little && masks == [0x00ff_0000, 0x0000_ff00, 0x0000_00ff] {
        for pixel in data.as_chunks_mut::<4>().0 {
            *pixel = swap_red_blue_opaque(*pixel);
        }
        return;
    }
    // 8-bit channels need only a shift and mask; the general scaling divides per pixel.
    let channels = Channels::new(masks);
    for pixel in data.as_chunks_mut::<4>().0.iter_mut() {
        let native = if little {
            u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]])
        } else {
            u32::from_be_bytes([pixel[0], pixel[1], pixel[2], pixel[3]])
        };
        pixel.copy_from_slice(&channels.pixel(native));
    }
}

/// Own the X11 `GetImage` reply so a normal tightly-packed 32-bpp frame can
/// become the returned RGBA frame without making a second full-size copy.
pub fn decode_ximage_owned<C: Connection>(
    conn: &C,
    screen: usize,
    depth: u8,
    width: u32,
    height: u32,
    mut data: Vec<u8>,
) -> Result<Image> {
    decode_ximage_owned_in_place(conn, screen, depth, width, height, &mut data)
}

/// [`decode_ximage_owned`] without taking ownership of the reply allocation.
/// `data` is emptied into the image only on the in-place 32-bpp path; on a
/// decode error, and on the general path that allocates the RGBA frame itself,
/// the allocation stays in `data` so a pool owner can recycle it instead of
/// dropping it.
fn decode_ximage_owned_in_place<C: Connection>(
    conn: &C,
    screen: usize,
    depth: u8,
    width: u32,
    height: u32,
    data: &mut Vec<u8>,
) -> Result<Image> {
    let setup = conn.setup();
    let format = setup
        .pixmap_formats
        .iter()
        .find(|p| p.depth == depth)
        .ok_or("X11 pixel format unavailable")?;
    let row = (width as usize)
        .checked_mul(4)
        .ok_or("image stride overflow")?;
    let len = row
        .checked_mul(height as usize)
        .ok_or("image byte size overflow")?;
    let pad = usize::from(format.scanline_pad);
    if format.bits_per_pixel == 32
        && pad != 0
        && row.checked_mul(8).is_some_and(|bits| bits % pad == 0)
        && data.len() == len
    {
        let visual = setup.roots[screen]
            .allowed_depths
            .iter()
            .flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == setup.roots[screen].root_visual)
            .ok_or("X11 root visual missing")?;
        decode_32bpp_in_place(
            data.as_mut_slice(),
            [visual.red_mask, visual.green_mask, visual.blue_mask],
            setup.image_byte_order == ImageOrder::LSB_FIRST,
        );
        return Ok(Image {
            width,
            height,
            rgba: std::mem::take(data),
            // As in `decode_ximage`: construction time for direct callers;
            // grab paths restamp this to the reply-completion instant.
            captured_at: Instant::now(),
        });
    }
    decode_ximage(conn, screen, depth, width, height, data.as_slice())
}

/// A private root-grab connection owned by a background capture worker.
pub struct Grabber {
    conn: x11rb::rust_connection::RustConnection,
    screen: usize,
    shm: ShmState,
}

/// Opens a connection for capture on a worker thread.
pub fn connect_grabber() -> Result<Grabber> {
    let (conn, screen) = x11rb::connect(None).map_err(|e| e.to_string())?;
    Ok(Grabber {
        conn,
        screen,
        shm: ShmState::default(),
    })
}

impl Grabber {
    pub fn grab(&mut self, requested: Rect) -> Result<Image> {
        grab_or_shm(&self.conn, self.screen, requested, &mut self.shm)
    }

    pub fn recycle(&mut self, image: Image) {
        self.shm.buffers.recycle(image.rgba);
    }
}

/// Bytes per row the server uses for a 32-bpp `ZPixmap` with the given scanline pad.
pub fn image_stride(width: u32, scanline_pad: u8) -> usize {
    let pad = usize::from(scanline_pad).max(8);
    (width as usize * 32).div_ceil(pad) * pad / 8
}

/// Consecutive MIT-SHM failures after which a capture owner stops trying shared memory.
const SHM_FAILURE_LIMIT: u8 = 3;

/// MIT-SHM state for one capture owner. The segment is a file descriptor passed to the
/// server (SHM 1.2), so no System V IPC or raw FFI is needed. A failed grab falls back to
/// `GetImage` for that capture only; after [`SHM_FAILURE_LIMIT`] failures in a row, every
/// later capture of this owner uses `GetImage`.
#[derive(Default)]
pub struct ShmState {
    segment: Option<ShmSegment>,
    /// Failed grabs since the last success.
    failures: u8,
    buffers: FrameBuffers,
}

impl ShmState {
    /// Detaches the server-side segment, if one is attached. The next grab creates a new one. The
    /// pixels must already be copied out: the server may write into the segment until it is detached.
    fn release<C: Connection>(&mut self, conn: &C) {
        if let Some(old) = self.segment.take() {
            let _ = conn.shm_detach(old.seg);
        }
    }
}

#[derive(Default)]
struct FrameBuffers {
    len: usize,
    free: Vec<Vec<u8>>,
}

impl FrameBuffers {
    fn take(&mut self, len: usize) -> Vec<u8> {
        if self.len != len {
            self.free.clear();
            self.len = len;
        }
        self.free.pop().unwrap_or_else(|| vec![0; len])
    }

    fn recycle(&mut self, buffer: Vec<u8>) {
        if buffer.len() == self.len && self.len != 0 && self.free.len() < 3 {
            self.free.push(buffer);
        }
    }
}

struct ShmSegment {
    seg: u32,
    /// The server writes into this file's pages; reading it back sees those pixels.
    file: File,
    len: usize,
}

/// Captures through MIT-SHM when available and falls back to `GetImage` otherwise.
pub fn grab_or_shm<C: Connection>(
    conn: &C,
    screen: usize,
    requested: Rect,
    state: &mut ShmState,
) -> Result<Image> {
    // Clip first so an offscreen request is an error and never disables SHM.
    let rect = requested
        .intersect(root_bounds(conn, screen))
        .ok_or("capture rectangle offscreen")?;
    if state.failures < SHM_FAILURE_LIMIT {
        match grab_shm(conn, screen, rect, state) {
            Ok(image) => {
                state.failures = 0;
                return Ok(image);
            }
            Err(error) => {
                state.failures = state.failures.saturating_add(1);
                if state.failures >= SHM_FAILURE_LIMIT {
                    eprintln!(
                        "FlameWM: shared-memory capture disabled after {SHM_FAILURE_LIMIT} failures; using GetImage: {error}"
                    );
                } else {
                    eprintln!(
                        "FlameWM: shared-memory capture failed; using GetImage for this capture: {error}"
                    );
                }
                // Detach before dropping the segment handle: dropping `ShmSegment` only closes
                // the local file, so clearing it without this request leaks the server-side
                // segment for the life of the connection.
                state.release(conn);
            }
        }
    }
    grab(conn, screen, rect)
}

fn grab_shm<C: Connection>(
    conn: &C,
    screen: usize,
    rect: Rect,
    state: &mut ShmState,
) -> Result<Image> {
    let root_info = &conn.setup().roots[screen];
    let root = root_info.root;
    let pad = conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|p| p.depth == root_info.root_depth && p.bits_per_pixel == 32)
        .map(|p| p.scanline_pad)
        .ok_or("shm needs a 32-bpp root format")?;
    let len = bounded_frame_len(image_stride(rect.w, pad), rect.h)?;
    let reuse = matches!(&state.segment, Some(s) if s.len >= len);
    if !reuse {
        state.release(conn);
        state.segment = Some(create_segment(conn, len)?);
    }
    let segment = state.segment.as_ref().ok_or("shm segment missing")?;
    let reply = conn
        .shm_get_image(
            root,
            i16::try_from(rect.x).map_err(|_| "X11 coordinate overflow")?,
            i16::try_from(rect.y).map_err(|_| "X11 coordinate overflow")?,
            u16::try_from(rect.w).map_err(|_| "capture width exceeds X11 limit")?,
            u16::try_from(rect.h).map_err(|_| "capture height exceeds X11 limit")?,
            u32::MAX,
            u8::from(ImageFormat::Z_PIXMAP),
            segment.seg,
            0,
        )
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    // The reply arrives after the server finished writing, so the bytes are complete here.
    let mut data = state.buffers.take(len);
    if let Err(error) = segment.file.read_exact_at(&mut data, 0) {
        // Return the pooled allocation before failing: a caller only recycles
        // an `Image`, so on `Err` this buffer would otherwise be dropped and
        // every failed capture would allocate a fresh frame.
        state.buffers.recycle(data);
        return Err(error.to_string());
    }
    // Grab completed with the reply and readback above; stamp before conversion.
    let captured_at = Instant::now();
    // The in-place decoder leaves `data` for us on a decode error and on the
    // general path; on the fast path it is empty because the image took it.
    let decoded =
        decode_ximage_owned_in_place(conn, screen, reply.depth, rect.w, rect.h, &mut data);
    state.buffers.recycle(data);
    let mut image = decoded?;
    image.captured_at = captured_at;
    Ok(image)
}

fn create_segment<C: Connection>(conn: &C, len: usize) -> Result<ShmSegment> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = if Path::new("/dev/shm").is_dir() {
        PathBuf::from("/dev/shm")
    } else {
        std::env::temp_dir()
    };
    let path = dir.join(format!(
        "flamewm-capture-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| e.to_string())?;
    // Unlink at once: our handles and the server's descriptor keep the memory alive.
    let _ = std::fs::remove_file(&path);
    file.set_len(len as u64).map_err(|e| e.to_string())?;
    let seg = conn.generate_id().map_err(|e| e.to_string())?;
    let server_fd = file.try_clone().map_err(|e| e.to_string())?;
    if let Err(error) = conn
        .shm_attach_fd(seg, server_fd, false)
        .map_err(|e| e.to_string())
        .and_then(|cookie| cookie.check().map_err(|e| e.to_string()))
    {
        // The attach reply is ambiguous: the server may have attached the
        // segment before reporting an error, and dropping `seg` would then
        // leak it for the life of the connection. Detach best-effort, as in
        // `finish` (result dropped unchecked, so detaching a segment that
        // was never attached surfaces no error). Keep the attach error.
        let _ = conn.shm_detach(seg);
        return Err(error);
    }
    Ok(ShmSegment { seg, file, len })
}

#[cfg(test)]
mod shm_layout_tests {
    use super::{FrameBuffers, image_stride};

    #[test]
    fn frame_buffers_reuse_and_bound_storage() {
        let mut buffers = FrameBuffers::default();
        let mut frame = buffers.take(4);
        frame.copy_from_slice(&[1, 2, 3, 4]);
        let pointer = frame.as_ptr();
        buffers.recycle(frame);
        let frame = buffers.take(4);
        assert_eq!(frame.as_ptr(), pointer);
        assert_eq!(frame, [1, 2, 3, 4]);
        for _ in 0..4 {
            buffers.recycle(vec![0; 4]);
        }
        assert_eq!(buffers.free.len(), 3);
    }

    #[test]
    fn frame_buffers_discard_changed_sizes_and_late_returns() {
        let mut buffers = FrameBuffers::default();
        let old = buffers.take(4);
        buffers.recycle(vec![1; 4]);
        assert_eq!(buffers.take(8).len(), 8);
        assert_eq!(buffers.free.len(), 0);
        buffers.recycle(old);
        assert_eq!(buffers.free.len(), 0);
        buffers.recycle(vec![2; 8]);
        assert_eq!(buffers.take(8), vec![2; 8]);
    }

    #[test]
    fn stride_matches_server_padding() {
        // 32 bpp with 32-bit pad: one 4-byte pixel per column.
        assert_eq!(image_stride(3, 32), 12);
        assert_eq!(image_stride(2560, 32), 2560 * 4);
        // 64-bit pad rounds the row up to 8 bytes.
        assert_eq!(image_stride(3, 64), 16);
        assert_eq!(image_stride(1, 8), 4);
    }
}

pub fn grab<C: Connection>(conn: &C, screen: usize, requested: Rect) -> Result<Image> {
    let rect = requested
        .intersect(root_bounds(conn, screen))
        .ok_or("capture rectangle offscreen")?;
    bounded_frame_len(rect.w as usize * 4, rect.h)?;
    let root = conn.setup().roots[screen].root;
    let reply = conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            root,
            i16::try_from(rect.x).map_err(|_| "X11 coordinate overflow")?,
            i16::try_from(rect.y).map_err(|_| "X11 coordinate overflow")?,
            u16::try_from(rect.w).map_err(|_| "capture width exceeds X11 limit")?,
            u16::try_from(rect.h).map_err(|_| "capture height exceeds X11 limit")?,
            u32::MAX,
        )
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    // Grab completed with the reply above; stamp before conversion.
    let captured_at = Instant::now();
    let mut image = decode_ximage_owned(conn, screen, reply.depth, rect.w, rect.h, reply.data)?;
    image.captured_at = captured_at;
    Ok(image)
}

fn atom<C: Connection>(conn: &C, name: &[u8]) -> Result<u32> {
    conn.intern_atom(false, name)
        .map_err(|e| e.to_string())?
        .reply()
        .map(|r| r.atom)
        .map_err(|e| e.to_string())
}

pub fn active_window<C: Connection>(conn: &C, root: Window) -> Result<Window> {
    let active = atom(conn, b"_NET_ACTIVE_WINDOW")?;
    let property = conn
        .get_property(false, root, active, AtomEnum::WINDOW, 0, 1)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    property
        .value32()
        .and_then(|mut v| v.next())
        .filter(|id| *id != 0)
        .ok_or("no active window".into())
}

pub fn pointer_window<C: Connection>(conn: &C, root: Window) -> Result<Window> {
    conn.query_pointer(root)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())
        .and_then(|p| {
            (p.child != 0)
                .then_some(p.child)
                .ok_or("no window under pointer".into())
        })
}

pub fn window_rect<C: Connection>(conn: &C, root: Window, window: Window) -> Result<Rect> {
    let mut window = window;
    // Managed client windows can be reparented into a decoration frame.
    for _ in 0..12 {
        let tree = conn
            .query_tree(window)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        if tree.parent == root || tree.parent == 0 {
            break;
        }
        window = tree.parent;
    }
    let geom = conn
        .get_geometry(window)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    let translated = conn
        .translate_coordinates(window, root, 0, 0)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    let border = i32::from(geom.border_width);
    Ok(Rect {
        x: i32::from(translated.dst_x) - border,
        y: i32::from(translated.dst_y) - border,
        w: u32::from(geom.width) + border as u32 * 2,
        h: u32::from(geom.height) + border as u32 * 2,
    })
}

/// Blend the live ARGB cursor image into a root-relative screenshot. `XGetImage`
/// excludes hardware cursor sprites; this explicit option avoids surprising users.
pub fn blend_cursor<C: Connection>(conn: &C, image: &mut Image, root_rect: Rect) -> Result<()> {
    let cursor = conn
        .xfixes_get_cursor_image()
        .map_err(|e| format!("XFixes cursor unavailable: {e}"))?
        .reply()
        .map_err(|e| format!("XFixes cursor unavailable: {e}"))?;
    // A short or corrupt XFixes reply must be an error, never an out-of-bounds index.
    let expected = (cursor.width as usize)
        .checked_mul(cursor.height as usize)
        .ok_or("cursor image size overflow")?;
    if cursor.cursor_image.len() < expected {
        return Err("short XFixes cursor image reply".into());
    }
    let left = i32::from(cursor.x) - i32::from(cursor.xhot) - root_rect.x;
    let top = i32::from(cursor.y) - i32::from(cursor.yhot) - root_rect.y;
    for sy in 0..u32::from(cursor.height) {
        for sx in 0..u32::from(cursor.width) {
            let dx = left + sx as i32;
            let dy = top + sy as i32;
            if dx < 0 || dy < 0 || dx as u32 >= image.width || dy as u32 >= image.height {
                continue;
            }
            let argb = cursor.cursor_image[sy as usize * cursor.width as usize + sx as usize];
            let alpha = (argb >> 24) & 255;
            if alpha == 0 {
                continue;
            }
            let at = (dy as usize * image.width as usize + dx as usize) * 4;
            for (channel, shift) in [16, 8, 0].into_iter().enumerate() {
                let source = (argb >> shift) & 255;
                let old = u32::from(image.rgba[at + channel]);
                image.rgba[at + channel] =
                    ((source * alpha + old * (255 - alpha) + 127) / 255) as u8;
            }
        }
    }
    Ok(())
}

pub fn current_screen<C: Connection>(conn: &C, root: Window, full: Rect) -> Result<Rect> {
    let pointer = conn
        .query_pointer(root)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    if let Ok(cookie) = conn.randr_get_screen_resources_current(root)
        && let Ok(res) = cookie.reply()
    {
        for crtc in res.crtcs {
            if let Ok(cookie) = conn.randr_get_crtc_info(crtc, x11rb::CURRENT_TIME)
                && let Ok(info) = cookie.reply()
            {
                if info.width == 0 || info.height == 0 {
                    continue;
                }
                let rect = Rect {
                    x: i32::from(info.x),
                    y: i32::from(info.y),
                    w: u32::from(info.width),
                    h: u32::from(info.height),
                };
                if i32::from(pointer.root_x) >= rect.x
                    && i32::from(pointer.root_y) >= rect.y
                    && i32::from(pointer.root_x) < rect.x + rect.w as i32
                    && i32::from(pointer.root_y) < rect.y + rect.h as i32
                {
                    return Ok(rect.intersect(full).unwrap_or(full));
                }
            }
        }
    }
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipped_capture_and_reverse_drag() {
        let r = Rect::from_points(10, 30, 0, 2);
        assert_eq!(
            r,
            Rect {
                x: 0,
                y: 2,
                w: 11,
                h: 29
            }
        );
        assert_eq!(
            r.intersect(Rect {
                x: 4,
                y: 5,
                w: 3,
                h: 10
            }),
            Some(Rect {
                x: 4,
                y: 5,
                w: 3,
                h: 10
            })
        );
        assert!(
            r.intersect(Rect {
                x: 500,
                y: 0,
                w: 2,
                h: 2
            })
            .is_none()
        );
    }
    #[test]
    fn crop_preserves_rgba_layout() {
        let image = Image {
            width: 2,
            height: 2,
            rgba: vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255],
            captured_at: Instant::now(),
        };
        assert_eq!(
            image
                .crop(Rect {
                    x: 1,
                    y: 0,
                    w: 1,
                    h: 2
                })
                .unwrap()
                .rgba,
            [4, 5, 6, 255, 10, 11, 12, 255]
        );
    }
    #[test]
    fn crop_reuses_full_frame_storage_and_works_with_overlapping_rows() {
        let mut original = Vec::new();
        for i in 0..12u8 {
            original.extend_from_slice(&[i, i, i, 255]);
        }
        let image = Image {
            width: 4,
            height: 3,
            rgba: original,
            captured_at: Instant::now(),
        };
        let cropped = image
            .crop(Rect {
                x: 1,
                y: 1,
                w: 3,
                h: 2,
            })
            .unwrap();
        assert_eq!((cropped.width, cropped.height), (3, 2));
        assert_eq!(
            cropped
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| p[0])
                .collect::<Vec<_>>(),
            [5, 6, 7, 9, 10, 11]
        );
        let image = Image {
            width: 1,
            height: 1,
            rgba: vec![2, 3, 4, 255],
            captured_at: Instant::now(),
        };
        let ptr = image.rgba.as_ptr();
        assert_eq!(
            image
                .crop(Rect {
                    x: 0,
                    y: 0,
                    w: 1,
                    h: 1
                })
                .unwrap()
                .rgba
                .as_ptr(),
            ptr
        );
    }

    #[test]
    fn owned_ximage_fast_path_matches_mask_decoding_and_reuses_pixels() {
        let expected = [[0x12, 0x34, 0x56, 255], [0xa0, 0xb0, 0xc0, 255]];
        for little in [true, false] {
            let mut bytes = Vec::new();
            for word in [0x0012_3456u32, 0x00a0_b0c0] {
                bytes.extend_from_slice(&if little {
                    word.to_le_bytes()
                } else {
                    word.to_be_bytes()
                });
            }
            let ptr = bytes.as_ptr();
            decode_32bpp_in_place(&mut bytes, [0x00ff_0000, 0x0000_ff00, 0x0000_00ff], little);
            assert_eq!(bytes.as_ptr(), ptr, "must preserve reply allocation");
            for (pixel, wanted) in bytes.as_chunks::<4>().0.iter().zip(expected) {
                assert_eq!(*pixel, wanted);
            }
        }
    }

    #[test]
    fn owned_ximage_fast_path_preserves_nonstandard_channel_masks() {
        let mut bytes = 0x0045_2311u32.to_le_bytes().to_vec();
        decode_32bpp_in_place(&mut bytes, [0x0000_00ff, 0x0000_ff00, 0x00ff_0000], true);
        assert_eq!(bytes, [0x11, 0x23, 0x45, 0xff]);
    }

    #[test]
    fn png_encoder_writes_full_rgba() {
        let img = Image {
            width: 1,
            height: 1,
            rgba: vec![0xef, 0x40, 0x48, 255],
            captured_at: Instant::now(),
        };
        let mut encoded = Vec::new();
        img.write_png(&mut encoded).unwrap();
        assert!(encoded.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(encoded.len() > 32);
        let mut reader = png::Decoder::new(std::io::Cursor::new(encoded))
            .read_info()
            .unwrap();
        let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut decoded).unwrap();
        assert_eq!((frame.width, frame.height), (1, 1));
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        assert_eq!(&decoded[..frame.buffer_size()], img.rgba);
    }

    #[test]
    fn png_encoder_rejects_short_pixel_buffer() {
        let img = Image {
            width: 2,
            height: 1,
            rgba: vec![0; 4],
            captured_at: Instant::now(),
        };
        let mut encoded = Vec::new();
        assert!(img.write_png(&mut encoded).is_err());
        assert_eq!(encoded.len(), 0);
    }
    #[test]
    fn fast_8bit_path_matches_general_scaling() {
        // Same answer whether a channel takes the shift path or the scaling path.
        let masks = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff];
        for value in [0u32, 0x0012_3456, 0x00ff_ffff, 0x0080_8080] {
            let mut fast = value.to_le_bytes();
            decode_32bpp_in_place(&mut fast, masks, true);
            let expected = [
                component(value, masks[0]),
                component(value, masks[1]),
                component(value, masks[2]),
                255,
            ];
            assert_eq!(fast, expected, "value {value:#x}");
        }
    }

    #[test]
    fn component_masks_scale_565() {
        assert_eq!(component(0xf800, 0xf800), 255);
        assert_eq!(component(0x07e0, 0x07e0), 255);
        assert_eq!(component(0x001f, 0x001f), 255);
        assert_eq!(component(0x0010, 0x001f), 132);
    }
}

#[cfg(test)]
mod bench_capture;

#[cfg(test)]
mod swizzle_tests {
    use super::{Channels, decode_32bpp_in_place};

    #[test]
    fn xrgb_fast_path_matches_the_channel_decoder() {
        let masks = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff];
        // 33 whole pixels and a three byte tail that must stay untouched.
        let source: Vec<u8> = (0..135u32).map(|i| (i * 97 + 13) as u8).collect();
        let mut actual = source.clone();
        decode_32bpp_in_place(&mut actual[..], masks, true);
        let channels = Channels::new(masks);
        let mut expected = source;
        for pixel in expected.as_chunks_mut::<4>().0 {
            *pixel = channels.pixel(u32::from_le_bytes(*pixel));
        }
        assert_eq!(actual, expected);
    }
}
