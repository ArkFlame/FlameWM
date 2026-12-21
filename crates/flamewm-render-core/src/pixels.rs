//! Backend-neutral pixel operations. CPU and GPU renderers implement [`PixelBackend`]; X11 and
//! Wayland call the same operations and never copy shared rendering logic per backend.

use std::cell::RefCell;

/// Largest scratch buffer the batch kernels retain between calls. A bigger buffer is released
/// instead, so a one-off huge surface cannot pin its bytes for the life of the thread.
const SCRATCH_RETAIN_BYTES: usize = 16 * 1024 * 1024;

/// Buffers the CPU batch path reuses across frames: the full-frame copy for ops that cannot run
/// in place, and the clip-sized region the clipped fill and backdrop helpers need.
#[derive(Default)]
struct BatchScratch {
    frame: Vec<u8>,
    region: Vec<u8>,
}

impl BatchScratch {
    /// Drops a buffer that grew past the retention cap; smaller ones keep their capacity.
    fn retain(buffer: &mut Vec<u8>) {
        if buffer.capacity() > SCRATCH_RETAIN_BYTES {
            // Reassigning frees the allocation; `clear()` would keep the oversized capacity.
            drop(std::mem::take(buffer));
        }
    }
}

thread_local! {
    /// Backing store for [`PixelBackend::paint_batch`]'s default implementation. A backend that
    /// keeps its own buffers (like `SoftPixels`) never touches it.
    static BATCH_SCRATCH: RefCell<BatchScratch> = RefCell::new(BatchScratch::default());
    /// Clip-sized buffer for in-place clipped fills, so they do not force the whole-frame scratch
    /// copy that the blur and backdrop ops need.
    static INPLACE_REGION: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    /// Clip-sized region for the stand-alone backdrop path, retained across calls so a backdrop
    /// outside the batch path does not allocate a fresh buffer on every paint.
    static BACKDROP_REGION: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Which pixel backend the `renderAcceleration` setting requests. `Cpu` is the default; `Gpu` is
/// opt-in and every GPU failure falls back to the CPU backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderAcceleration {
    #[default]
    Cpu,
    Gpu,
}

impl RenderAcceleration {
    #[must_use]
    pub fn from_setting(value: &str) -> Self {
        if value.trim().eq_ignore_ascii_case("gpu") {
            Self::Gpu
        } else {
            Self::Cpu
        }
    }

    #[must_use]
    pub const fn as_setting(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }
}

/// Device-pixel rounded rectangle with its origin at the top-left of the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundedRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub radius: u32,
}

impl RoundedRect {
    /// Clamps the corner radius to half the shorter side, the largest radius that still fits.
    /// Backends receive normalized rectangles only.
    #[must_use]
    pub fn normalized(self) -> Self {
        Self {
            radius: self.radius.min(self.width.min(self.height) / 2),
            ..self
        }
    }

    /// The rectangle `thickness` pixels inside this one, with the corner radius reduced by the
    /// same amount. A stroke of this rectangle is this rectangle minus its inset.
    #[must_use]
    pub fn inset(self, thickness: u32) -> Self {
        let double = thickness.saturating_mul(2);
        // `as i32` would wrap a thickness past i32::MAX into a negative inset that moves the
        // edge outward; saturate instead so a huge stroke only ever shrinks the rect.
        let inset = i32::try_from(thickness).unwrap_or(i32::MAX);
        Self {
            x: self.x.saturating_add(inset),
            y: self.y.saturating_add(inset),
            width: self.width.saturating_sub(double),
            height: self.height.saturating_sub(double),
            radius: self.radius.saturating_sub(thickness),
        }
    }
}

/// One step of a frame batch. Steps apply in order to the same frame. The blend variants borrow
/// their pixels, so an op is cheap to copy and the caller keeps the coverage or image buffers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PixelOp<'a> {
    /// Source-over `color` through `outer` minus `hole`, as [`PixelBackend::fill_rounded_rect`].
    /// A stroke is a fill whose `hole` is the rectangle inset by the stroke width.
    FillRoundedRect {
        outer: RoundedRect,
        hole: Option<RoundedRect>,
        color: [u8; 4],
    },
    /// Whole-frame blur, as [`PixelBackend::blur_rgba`].
    Blur { radius: f32 },
    /// Source-over `color` through `mask`: one 8-bit coverage per pixel, row-major, `width` x
    /// `height`, with its top-left at device pixel (`x`, `y`). A pixel's alpha is
    /// `color[3] * mask / 255` and its colour is `color` straight. Pixels outside the frame are
    /// skipped. Text runs use this with an Xft A8 glyph mask, tinted by the text colour.
    BlendMask {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        mask: &'a [u8],
        color: [u8; 4],
    },
    /// Source-over of premultiplied RGBA8 `rgba` (`width` x `height`, row-major) at device pixel
    /// (`x`, `y`), as XRender `PictOpOver` composites a premultiplied ARGB32 image. Pixels outside
    /// the frame are skipped.
    BlendImage {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        rgba: &'a [u8],
    },
    /// A node backdrop: the blur (`radius` px, as [`PixelBackend::blur_rgba`]) of the pixels under
    /// `clip` (device x, y, width, height, inside the frame), written opaque where
    /// [`inside_node_shape`] holds for the rounded rect `node` with corner `corner`. Pixels outside
    /// that shape keep the frame. A zero radius or an empty clip is a no-op.
    BackdropBlur {
        clip: (i32, i32, u32, u32),
        node: (i32, i32, u32, u32),
        corner: u32,
        radius: f32,
    },
    /// `FillRoundedRect` composited only inside `clip` (device x, y, width, height, inside the
    /// frame). Pixels outside `clip` keep the frame, as a clipped AA stroke leaves them.
    FillRoundedRectClipped {
        outer: RoundedRect,
        hole: Option<RoundedRect>,
        color: [u8; 4],
        clip: (i32, i32, u32, u32),
    },
}

/// Byte length of a `width` x `height` RGBA8 frame, or `None` when it overflows `usize`. Every
/// frame-length check goes through here, so an extreme size is rejected instead of wrapping.
#[must_use]
fn rgba_len(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// The clipped rounded fill on the CPU: the fill runs on a copy of the `clip` rows, shifted to the
/// copy's origin, and only those rows are written back. Pixels outside `clip` are never touched.
#[allow(clippy::too_many_arguments)]
fn fill_clipped_cpu<B: PixelBackend + ?Sized>(
    backend: &mut B,
    region: &mut Vec<u8>,
    pixels: &mut [u8],
    width: u32,
    height: u32,
    outer: RoundedRect,
    hole: Option<RoundedRect>,
    color: [u8; 4],
    clip: (i32, i32, u32, u32),
) -> Result<(), String> {
    if rgba_len(width, height) != Some(pixels.len()) {
        return Err("clipped fill frame does not match its size".to_owned());
    }
    let (x, y, w, h) = clip;
    if w == 0 || h == 0 {
        return Ok(());
    }
    if x < 0
        || y < 0
        || i64::from(x) + i64::from(w) > i64::from(width)
        || i64::from(y) + i64::from(h) > i64::from(height)
    {
        return Err("fill clip leaves the frame".to_owned());
    }
    if x == 0 && y == 0 && w == width && h == height {
        // The clip is the whole frame: the region copy in and back out would be two full-frame
        // passes for nothing.
        return backend.fill_rounded_rect(pixels, width, height, outer, hole, color);
    }
    let stride = width as usize * 4;
    let row_bytes = w as usize * 4;
    region.clear();
    region.reserve(row_bytes * h as usize);
    for row in 0..h as usize {
        let start = (y as usize + row) * stride + x as usize * 4;
        region.extend_from_slice(&pixels[start..start + row_bytes]);
    }
    let shift = |rect: RoundedRect| RoundedRect {
        x: rect.x - x,
        y: rect.y - y,
        ..rect
    };
    backend.fill_rounded_rect(region, w, h, shift(outer), hole.map(shift), color)?;
    for row in 0..h as usize {
        let start = (y as usize + row) * stride + x as usize * 4;
        pixels[start..start + row_bytes]
            .copy_from_slice(&region[row * row_bytes..(row + 1) * row_bytes]);
    }
    Ok(())
}

/// Whether pixel `(px, py)` lies inside the rounded rect `node` (device x, y, width, height) with
/// corner radius `radius`, sampled at the pixel centre. The hard-edged test the node backdrop uses.
#[must_use]
pub fn inside_node_shape(px: i32, py: i32, node: (i32, i32, u32, u32), radius: u32) -> bool {
    let (x, y, width, height) = node;
    // Saturating: an extreme node origin must not overflow `i32` subtraction in debug builds.
    let lx = px.saturating_sub(x) as f32 + 0.5;
    let ly = py.saturating_sub(y) as f32 + 0.5;
    let (w, h) = (width as f32, height as f32);
    if lx < 0.0 || ly < 0.0 || lx > w || ly > h {
        return false;
    }
    let r = (radius as f32).min(w / 2.0).min(h / 2.0);
    let cx = lx.clamp(r, w - r);
    let cy = ly.clamp(r, h - r);
    (lx - cx).powi(2) + (ly - cy).powi(2) <= r * r
}

/// [`PixelOp::BackdropBlur`] on any backend: blurs the `clip` region through `backend.blur_rgba`
/// and writes it opaque inside the node shape. The clip must lie inside the frame.
///
/// # Errors
/// Returns `Err` when the clip leaves the frame, the frame length is wrong, or the blur fails.
/// `pixels` is untouched on error.
#[allow(clippy::too_many_arguments)]
pub fn backdrop_blur_cpu<B: PixelBackend + ?Sized>(
    backend: &mut B,
    pixels: &mut [u8],
    width: u32,
    height: u32,
    clip: (i32, i32, u32, u32),
    node: (i32, i32, u32, u32),
    corner: u32,
    radius: f32,
) -> Result<(), String> {
    BACKDROP_REGION.with(|cell| {
        let mut region = cell.borrow_mut();
        let result = backdrop_blur_into(
            backend,
            &mut region,
            pixels,
            width,
            height,
            clip,
            node,
            corner,
            radius,
        );
        // A one-off huge clip must not pin its bytes for the life of the thread.
        if region.capacity() > SCRATCH_RETAIN_BYTES {
            *region = Vec::new();
        }
        result
    })
}

/// [`backdrop_blur_cpu`] with a caller-owned region buffer, so the batch path reuses one
/// allocation instead of one per backdrop.
#[allow(clippy::too_many_arguments)]
fn backdrop_blur_into<B: PixelBackend + ?Sized>(
    backend: &mut B,
    region: &mut Vec<u8>,
    pixels: &mut [u8],
    width: u32,
    height: u32,
    clip: (i32, i32, u32, u32),
    node: (i32, i32, u32, u32),
    corner: u32,
    radius: f32,
) -> Result<(), String> {
    if rgba_len(width, height) != Some(pixels.len()) {
        return Err("backdrop frame does not match its size".to_owned());
    }
    let (x, y, w, h) = clip;
    if w == 0 || h == 0 || radius <= 0.0 {
        return Ok(());
    }
    if x < 0
        || y < 0
        || i64::from(x) + i64::from(w) > i64::from(width)
        || i64::from(y) + i64::from(h) > i64::from(height)
    {
        return Err("backdrop clip leaves the frame".to_owned());
    }
    let stride = width as usize * 4;
    let row_bytes = w as usize * 4;
    region.clear();
    region.reserve(row_bytes * h as usize);
    for row in 0..h as usize {
        let start = (y as usize + row) * stride + x as usize * 4;
        region.extend_from_slice(&pixels[start..start + row_bytes]);
    }
    backend.blur_rgba(region, w, h, radius)?;
    for row in 0..h as i32 {
        let Some((first, last)) = node_row_span(x, y + row, w, node, corner) else {
            continue;
        };
        // The span is one interval, so the row is a single contiguous copy; only the alpha bytes
        // are then forced opaque.
        let src = row as usize * w as usize + first as usize;
        let src_end = row as usize * w as usize + last as usize;
        let dest = (y + row) as usize * stride + (x as usize + first as usize) * 4;
        let dest_end = dest + (last - first) as usize * 4;
        pixels[dest..dest_end].copy_from_slice(&region[src * 4..src_end * 4]);
        for alpha in pixels[dest + 3..dest_end].iter_mut().step_by(4) {
            *alpha = 255;
        }
    }
    Ok(())
}

/// Clip-local column range `[first, last)` of row `py` (`clip_w` wide, starting at `clip_x`) that
/// `inside_node_shape` accepts, or `None` when the row misses the node.
///
/// The inside set of one row of a rounded rect is a single interval, so it is computed in closed
/// form: the whole width away from the corner bands, and inside a band the chord of the corner
/// circle at the row's height. The float estimate can land a pixel off at a chord end, so both
/// ends are then walked onto the per-pixel `inside_node_shape` test, which stays the oracle. The
/// golden and boundary tests check this against the per-pixel test.
fn node_row_span(
    clip_x: i32,
    py: i32,
    clip_w: u32,
    node: (i32, i32, u32, u32),
    radius: u32,
) -> Option<(u32, u32)> {
    let (node_x, node_y, node_w, node_h) = node;
    // Node-local centre of the row, with the same range rule `inside_node_shape` applies.
    let ly = py.saturating_sub(node_y) as f32 + 0.5;
    let (w, h) = (node_w as f32, node_h as f32);
    if clip_w == 0 || ly < 0.0 || ly > h {
        return None;
    }
    let r = (radius as f32).min(w / 2.0).min(h / 2.0);
    // Inside set of this row in node-local x, as a closed interval of pixel-centre coordinates.
    let (lo, hi) = if ly >= r && ly <= h - r {
        (0.0, w)
    } else {
        let cy = if ly < r { r } else { h - r };
        let dy = ly - cy;
        let half = (r * r - dy * dy).max(0.0).sqrt();
        ((r - half).max(0.0), (w - r + half).min(w))
    };
    // Node-local column of the clip's first pixel, and the clip's last column.
    let window_first = i64::from(clip_x) - i64::from(node_x);
    let last_col = i64::from(clip_w) - 1;
    // Pixel centres `c + 0.5` lie in `[lo, hi]` for c in `ceil(lo - 0.5)..=floor(hi - 0.5)`.
    // Widened by one pixel on each side so float rounding cannot drop an end.
    let estimate_first = (lo - 0.5).ceil() as i64 - window_first - 1;
    let estimate_last = (hi - 0.5).floor() as i64 - window_first + 1;
    let inside = |col: i64| inside_node_shape((i64::from(clip_x) + col) as i32, py, node, radius);
    let mut first = estimate_first.max(0);
    let mut last = estimate_last.min(last_col);
    while first <= last && !inside(first) {
        first += 1;
    }
    while last >= first && !inside(last) {
        last -= 1;
    }
    if first > last {
        return None;
    }
    // The walks stopped on inside pixels; the ends are exact because the set is one interval.
    while first > 0 && inside(first - 1) {
        first -= 1;
    }
    while last < last_col && inside(last + 1) {
        last += 1;
    }
    Some((first as u32, (last + 1) as u32))
}

impl PixelOp<'_> {
    /// The op with its rectangles normalized, as the backends require.
    #[must_use]
    pub fn normalized(self) -> Self {
        match self {
            Self::FillRoundedRect { outer, hole, color } => Self::FillRoundedRect {
                outer: outer.normalized(),
                hole: hole.map(RoundedRect::normalized),
                color,
            },
            Self::FillRoundedRectClipped {
                outer,
                hole,
                color,
                clip,
            } => Self::FillRoundedRectClipped {
                outer: outer.normalized(),
                hole: hole.map(RoundedRect::normalized),
                color,
                clip,
            },
            other => other,
        }
    }
}

/// CPU compositing for [`PixelOp::BlendMask`] and [`PixelOp::BlendImage`] over a straight RGBA8
/// frame. Each pixel uses the same source-over formula as the fills: straight colour with
/// `a = color[3] * mask / 255` for masks, premultiplied colour with `a = rgba[3] / 255` for images.
///
/// # Errors
/// Returns `Err` for other ops, a frame whose length is not `width * height * 4`, or a source
/// buffer whose length does not match its rectangle. `pixels` is untouched on error.
pub fn composite_cpu(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    op: PixelOp<'_>,
) -> Result<(), String> {
    if rgba_len(width, height) != Some(pixels.len()) {
        return Err("pixel buffer does not match its size".to_owned());
    }
    let (x, y, rect_width, rect_height, bytes_per_pixel) = match op {
        PixelOp::BlendMask {
            x,
            y,
            width,
            height,
            mask,
            ..
        } => (x, y, width, height, (mask.len(), 1)),
        PixelOp::BlendImage {
            x,
            y,
            width,
            height,
            rgba,
        } => (x, y, width, height, (rgba.len(), 4)),
        _ => return Err("not a blend op".to_owned()),
    };
    let (source_len, stride) = bytes_per_pixel;
    let source_bytes = (rect_width as usize)
        .checked_mul(rect_height as usize)
        .and_then(|pixels| pixels.checked_mul(stride));
    if source_bytes != Some(source_len) {
        return Err("blend source does not match its size".to_owned());
    }
    // Columns of the rectangle that land inside the frame, shared by every row. Kept in i64:
    // negating `x` and adding it back can overflow i32 at the extremes.
    let col_start = (-i64::from(x.min(0))).min(i64::from(rect_width));
    let col_end = (i64::from(width) - i64::from(x)).clamp(0, i64::from(rect_width));
    if col_start >= col_end {
        return Ok(());
    }
    let span = (col_end - col_start) as usize;
    let frame_x = (i64::from(x) + col_start) as usize;
    // The blended alpha depends only on the colour alpha and the 8-bit coverage, so a large mask
    // builds its table once per op instead of once per row or per pixel. A glyph-sized mask costs
    // fewer evaluations than the 256-entry table, so it computes the same alpha inline.
    let mask_alpha = match op {
        PixelOp::BlendMask { color, .. } if span * rect_height as usize >= MASK_LUT_MIN_PIXELS => {
            Some(mask_alpha_lut(color))
        }
        _ => None,
    };
    for row in 0..rect_height {
        // i64 row position: `y + row` and `height as i32` overflow for extreme values.
        let frame_y = i64::from(y) + i64::from(row);
        if !(0..i64::from(height)).contains(&frame_y) {
            continue;
        }
        let src_index = row as usize * rect_width as usize + col_start as usize;
        let dst_start = (frame_y as usize * width as usize + frame_x) * 4;
        let dst = &mut pixels[dst_start..dst_start + span * 4];
        match op {
            PixelOp::BlendMask { mask, color, .. } => {
                blend_mask_span_with(
                    dst,
                    &mask[src_index..src_index + span],
                    color,
                    mask_alpha.as_ref(),
                );
            }
            PixelOp::BlendImage { rgba, .. } => {
                blend_image_span(dst, &rgba[src_index * 4..(src_index + span) * 4]);
            }
            _ => {}
        }
    }
    Ok(())
}

/// True when `ops` can run in place on a `frame_len`-byte frame with no error possible: the frame
/// matches `width` x `height`, and every op is a rounded fill or a blend whose source length
/// matches its rectangle. Both fill backends fail only on a frame-length mismatch, so these checks
/// are exactly the ones that could otherwise return `Err` mid-batch. Anything else keeps the
/// copy-based path, which restores the frame on error.
pub(crate) fn paints_in_place(
    frame_len: usize,
    width: u32,
    height: u32,
    ops: &[PixelOp<'_>],
) -> bool {
    if rgba_len(width, height) != Some(frame_len) {
        return false;
    }
    ops.iter().all(|op| match *op {
        PixelOp::FillRoundedRect { .. } => true,
        // A clipped fill only touches its clip rows, so it can run on the frame with a reusable
        // region buffer. Empty clips are no-ops; a non-empty clip must lie inside the frame.
        PixelOp::FillRoundedRectClipped {
            clip: (x, y, w, h), ..
        } => {
            w == 0
                || h == 0
                || (x >= 0
                    && y >= 0
                    && i64::from(x) + i64::from(w) <= i64::from(width)
                    && i64::from(y) + i64::from(h) <= i64::from(height))
        }
        PixelOp::BlendMask {
            width,
            height,
            mask,
            ..
        } => (width as usize).checked_mul(height as usize) == Some(mask.len()),
        PixelOp::BlendImage {
            width,
            height,
            rgba,
            ..
        } => {
            (width as usize)
                .checked_mul(height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                == Some(rgba.len())
        }
        _ => false,
    })
}

/// Integer `round(t / 255)` for `t <= 255 * 255`, exact for every input in that range.
#[inline]
fn div255(t: u32) -> u32 {
    let t = t + 128;
    (t + (t >> 8)) >> 8
}

/// Source-over of straight `color` through per-pixel `mask` coverage onto RGBA8 `dst`.
/// Zero coverage leaves the pixel, full coverage writes the colour, and the rest blend.
#[cfg(test)]
fn blend_mask_span(dst: &mut [u8], mask: &[u8], color: [u8; 4]) {
    blend_mask_span_with(dst, mask, color, Some(&mask_alpha_lut(color)));
}

/// Masks with at least this many pixels in the blended span build the [`mask_alpha_lut`] table.
const MASK_LUT_MIN_PIXELS: usize = 256;

/// The blended alpha of every 8-bit coverage for `color`, the value [`blend_mask_span_with`]
/// reads per pixel. Entry `c` is `round(color[3] * c / 255)`.
fn mask_alpha_lut(color: [u8; 4]) -> [u8; 256] {
    let colour_alpha = u32::from(color[3]);
    let mut table = [0u8; 256];
    for (coverage, alpha) in table.iter_mut().enumerate() {
        *alpha = div255(colour_alpha * coverage as u32) as u8;
    }
    table
}

/// The single-span entry point. `alpha_of` is the table [`mask_alpha_lut`] built for `color`, or
/// `None` to evaluate the same `div255(color[3] * coverage)` inline. Both yield identical bytes.
fn blend_mask_span_with(dst: &mut [u8], mask: &[u8], color: [u8; 4], alpha_of: Option<&[u8; 256]>) {
    // Alpha zero would leave every pixel untouched, so the whole span can be skipped.
    if color[3] == 0 {
        return;
    }
    let solid = [color[0], color[1], color[2], 255];
    let colour_alpha = u32::from(color[3]);
    for (pixel, &coverage) in dst.as_chunks_mut::<4>().0.iter_mut().zip(mask) {
        let alpha = match alpha_of {
            Some(table) => table[usize::from(coverage)],
            None => div255(colour_alpha * u32::from(coverage)) as u8,
        };
        match alpha {
            0 => {}
            255 => pixel.copy_from_slice(&solid),
            a => {
                let a = u32::from(a);
                let inverse = 255 - a;
                for channel in 0..3 {
                    pixel[channel] =
                        div255(u32::from(color[channel]) * a + u32::from(pixel[channel]) * inverse)
                            as u8;
                }
                pixel[3] = (a + div255(u32::from(pixel[3]) * inverse)) as u8;
            }
        }
    }
}

/// Premultiplied source-over of `rgba` onto RGBA8 `dst`. Transparent source pixels leave the
/// destination, opaque ones copy.
fn blend_image_span(dst: &mut [u8], rgba: &[u8]) {
    for (pixel, src) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(rgba.as_chunks::<4>().0.iter())
    {
        match src[3] {
            0 => {}
            255 => pixel.copy_from_slice(src),
            alpha => {
                let inverse = u32::from(255 - alpha);
                for channel in 0..3 {
                    // Premultiplied colour never exceeds alpha. Clamping keeps out-of-range input
                    // from wrapping in `as u8`; valid input is unchanged.
                    let colour = u32::from(src[channel].min(alpha));
                    pixel[channel] = (colour + div255(u32::from(pixel[channel]) * inverse)) as u8;
                }
                pixel[3] = (u32::from(alpha) + div255(u32::from(pixel[3]) * inverse)) as u8;
            }
        }
    }
}

/// Pixel operations on straight RGBA8 buffers.
///
/// Fills are hard-edged: a pixel is either inside the rounded rectangle or not. Compositing is
/// `out.rgb = src.rgb * a + dst.rgb * (1 - a)` and `out.a = a + dst.a * (1 - a)` with
/// `a = color[3] / 255`, so the CPU and GPU backends compute the same result. Implementations must
/// leave `pixels` untouched when they return `Err`, so a caller can run another backend on the
/// same input.
pub trait PixelBackend {
    fn blur_rgba(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        radius: f32,
    ) -> Result<(), String>;

    /// Composites `color` through the coverage of `outer` minus `hole`. Both rectangles must be
    /// normalized by the caller.
    fn fill_rounded_rect(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        outer: RoundedRect,
        hole: Option<RoundedRect>,
        color: [u8; 4],
    ) -> Result<(), String>;

    /// Applies `ops` in order to one frame whose op rectangles are normalized. The default runs
    /// each op on a scratch copy and copies it back only when every op succeeds. A GPU backend
    /// overrides it to upload the frame once, run every op on the frame-resident target and read
    /// it back once.
    fn paint_batch(
        &mut self,
        pixels: &mut [u8],
        width: u32,
        height: u32,
        ops: &[PixelOp<'_>],
    ) -> Result<(), String> {
        if paints_in_place(pixels.len(), width, height, ops) {
            return apply_ops_in_place(self, pixels, width, height, ops);
        }
        // Reuse the thread's scratch so a batch with a blur or backdrop does not allocate a
        // frame-sized copy every paint.
        BATCH_SCRATCH.with(|cell| {
            let mut guard = cell.borrow_mut();
            let scratch = &mut *guard;
            let result = apply_ops_copied(
                self,
                pixels,
                &mut scratch.frame,
                &mut scratch.region,
                width,
                height,
                ops,
            );
            BatchScratch::retain(&mut scratch.frame);
            BatchScratch::retain(&mut scratch.region);
            result
        })
    }
}

/// The part of the frame one op can change, as [`op_reach`] reports it for a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    /// Changes nothing: an empty rectangle, or one entirely outside the frame.
    Nothing,
    /// Changes only the frame-clipped rectangle `[x0, x1) x [y0, y1)`.
    Rect { x0: i32, y0: i32, x1: i32, y1: i32 },
    /// Needs the whole frame: a whole-frame blur, or inputs that are invalid, so the whole-frame
    /// path reports exactly the error it always did.
    Whole,
}

/// The frame-clipped reach of the rectangle `(x, y, w, h)`.
fn rect_reach(x: i64, y: i64, w: i64, h: i64, width: u32, height: u32) -> Reach {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(i64::from(width));
    let y1 = (y + h).min(i64::from(height));
    if w <= 0 || h <= 0 || x0 >= x1 || y0 >= y1 {
        return Reach::Nothing;
    }
    Reach::Rect {
        x0: x0 as i32,
        y0: y0 as i32,
        x1: x1 as i32,
        y1: y1 as i32,
    }
}

/// The reach of a clip. A clip that leaves the frame is an error on the whole-frame path, so it
/// goes there and gets the same error.
fn clip_reach(clip: (i32, i32, u32, u32), width: u32, height: u32) -> Reach {
    let (x, y, w, h) = clip;
    if w == 0 || h == 0 {
        return Reach::Nothing;
    }
    if x < 0
        || y < 0
        || i64::from(x) + i64::from(w) > i64::from(width)
        || i64::from(y) + i64::from(h) > i64::from(height)
    {
        return Reach::Whole;
    }
    rect_reach(
        i64::from(x),
        i64::from(y),
        i64::from(w),
        i64::from(h),
        width,
        height,
    )
}

/// The frame region `op` can change. Backdrops and clipped fills change only their clip, because
/// the backdrop blurs the clip alone; a whole-frame blur changes everything.
fn op_reach(op: &PixelOp<'_>, width: u32, height: u32) -> Reach {
    match *op {
        PixelOp::Blur { .. } => Reach::Whole,
        PixelOp::FillRoundedRect { outer, .. } => rect_reach(
            i64::from(outer.x),
            i64::from(outer.y),
            i64::from(outer.width),
            i64::from(outer.height),
            width,
            height,
        ),
        PixelOp::FillRoundedRectClipped { clip, .. } | PixelOp::BackdropBlur { clip, .. } => {
            clip_reach(clip, width, height)
        }
        PixelOp::BlendMask {
            x,
            y,
            width: w,
            height: h,
            mask,
            ..
        } => {
            if mask.len() != w as usize * h as usize {
                return Reach::Whole;
            }
            rect_reach(
                i64::from(x),
                i64::from(y),
                i64::from(w),
                i64::from(h),
                width,
                height,
            )
        }
        PixelOp::BlendImage {
            x,
            y,
            width: w,
            height: h,
            rgba,
        } => {
            if rgba.len() != w as usize * h as usize * 4 {
                return Reach::Whole;
            }
            rect_reach(
                i64::from(x),
                i64::from(y),
                i64::from(w),
                i64::from(h),
                width,
                height,
            )
        }
    }
}

/// Union `[x0, x1) x [y0, y1)` of every op's reach, or `None` when an op needs the whole frame or
/// no op changes anything.
fn batch_bounds(width: u32, height: u32, ops: &[PixelOp<'_>]) -> Option<(i32, i32, i32, i32)> {
    let mut bounds: Option<(i32, i32, i32, i32)> = None;
    for op in ops {
        match op_reach(op, width, height) {
            Reach::Whole => return None,
            Reach::Nothing => {}
            Reach::Rect { x0, y0, x1, y1 } => {
                bounds = Some(match bounds {
                    None => (x0, y0, x1, y1),
                    Some((a, b, c, d)) => (a.min(x0), b.min(y0), c.max(x1), d.max(y1)),
                });
            }
        }
    }
    bounds
}

/// `op` moved so that the device point `(dx, dy)` becomes the origin of a sub-frame.
fn shift_op<'a>(op: PixelOp<'a>, dx: i32, dy: i32) -> PixelOp<'a> {
    let shift_rect = |r: RoundedRect| RoundedRect {
        x: r.x.saturating_sub(dx),
        y: r.y.saturating_sub(dy),
        ..r
    };
    let shift_xywh =
        |(x, y, w, h): (i32, i32, u32, u32)| (x.saturating_sub(dx), y.saturating_sub(dy), w, h);
    match op {
        PixelOp::FillRoundedRect { outer, hole, color } => PixelOp::FillRoundedRect {
            outer: shift_rect(outer),
            hole: hole.map(shift_rect),
            color,
        },
        PixelOp::FillRoundedRectClipped {
            outer,
            hole,
            color,
            clip,
        } => PixelOp::FillRoundedRectClipped {
            outer: shift_rect(outer),
            hole: hole.map(shift_rect),
            color,
            clip: shift_xywh(clip),
        },
        PixelOp::BackdropBlur {
            clip,
            node,
            corner,
            radius,
        } => PixelOp::BackdropBlur {
            clip: shift_xywh(clip),
            node: shift_xywh(node),
            corner,
            radius,
        },
        PixelOp::BlendMask {
            x,
            y,
            width,
            height,
            mask,
            color,
        } => PixelOp::BlendMask {
            x: x.saturating_sub(dx),
            y: y.saturating_sub(dy),
            width,
            height,
            mask,
            color,
        },
        PixelOp::BlendImage {
            x,
            y,
            width,
            height,
            rgba,
        } => PixelOp::BlendImage {
            x: x.saturating_sub(dx),
            y: y.saturating_sub(dy),
            width,
            height,
            rgba,
        },
        // A whole-frame blur never reaches a sub-frame: `batch_bounds` sends it to the whole-frame
        // path first.
        PixelOp::Blur { radius } => PixelOp::Blur { radius },
    }
}

/// Applies `ops` to `pixels` with atomic failure, copying only what the batch can change. The
/// batch runs on a copy of the union of its ops' reaches, and only that region is written back
/// on success. A batch with a whole-frame op, or any invalid input, runs on a full-frame copy.
/// `frame` and `region` are reusable scratch buffers.
pub(crate) fn apply_ops_copied<B: PixelBackend + ?Sized>(
    backend: &mut B,
    pixels: &mut [u8],
    frame: &mut Vec<u8>,
    region: &mut Vec<u8>,
    width: u32,
    height: u32,
    ops: &[PixelOp<'_>],
) -> Result<(), String> {
    let bounds = if rgba_len(width, height) == Some(pixels.len()) {
        batch_bounds(width, height, ops)
    } else {
        None
    };
    let Some((x0, y0, x1, y1)) = bounds else {
        frame.clear();
        frame.extend_from_slice(pixels);
        let result = apply_ops_to_scratch(backend, frame, region, width, height, ops);
        if result.is_ok() {
            pixels.copy_from_slice(&frame[..]);
        }
        return result;
    };
    let (sub_w, sub_h) = ((x1 - x0) as u32, (y1 - y0) as u32);
    let stride = width as usize * 4;
    let row_bytes = sub_w as usize * 4;
    frame.clear();
    // One exact reservation instead of the geometric regrowth of the row-by-row copy.
    frame.reserve(row_bytes * sub_h as usize);
    for row in y0 as usize..y1 as usize {
        let start = row * stride + x0 as usize * 4;
        frame.extend_from_slice(&pixels[start..start + row_bytes]);
    }
    let mut shifted = Vec::with_capacity(ops.len());
    for op in ops {
        if op_reach(op, width, height) != Reach::Nothing {
            shifted.push(shift_op(*op, x0, y0));
        }
    }
    let result = apply_ops_to_scratch(backend, frame, region, sub_w, sub_h, &shifted);
    if result.is_ok() {
        for row in 0..sub_h as usize {
            let dst = (y0 as usize + row) * stride + x0 as usize * 4;
            pixels[dst..dst + row_bytes]
                .copy_from_slice(&frame[row * row_bytes..(row + 1) * row_bytes]);
        }
    }
    result
}

/// Runs a batch that [`paints_in_place`] proved cannot fail directly on `pixels`, with no
/// full-frame copy. Fills, clipped fills and blends that passed validation reach here.
pub(crate) fn apply_ops_in_place<B: PixelBackend + ?Sized>(
    backend: &mut B,
    pixels: &mut [u8],
    width: u32,
    height: u32,
    ops: &[PixelOp<'_>],
) -> Result<(), String> {
    // Only fills and blends with valid sizes, and none of them can fail here, so the
    // batch runs directly on `pixels` and needs no full-frame copy for atomicity.
    for op in ops {
        match *op {
            PixelOp::FillRoundedRect { outer, hole, color } => {
                backend.fill_rounded_rect(pixels, width, height, outer, hole, color)?;
            }
            PixelOp::FillRoundedRectClipped {
                outer,
                hole,
                color,
                clip,
            } => {
                // The clipped fill only reads and writes the clip rows, so it can run on the
                // frame itself; the reusable region buffer keeps it allocation-free.
                INPLACE_REGION.with(|cell| {
                    let mut region = cell.borrow_mut();
                    let result = fill_clipped_cpu(
                        backend,
                        &mut region,
                        pixels,
                        width,
                        height,
                        outer,
                        hole,
                        color,
                        clip,
                    );
                    if region.capacity() > SCRATCH_RETAIN_BYTES {
                        *region = Vec::new();
                    }
                    result
                })?;
            }
            blend @ (PixelOp::BlendMask { .. } | PixelOp::BlendImage { .. }) => {
                composite_cpu(pixels, width, height, blend)?;
            }
            _ => unreachable!("paints_in_place admits only fills, clipped fills and blends"),
        }
    }
    Ok(())
}

/// Runs `ops` on `scratch`, which must already hold the frame at `width` x `height`. A caller
/// that keeps a frame-shaped scratch buffer reuses it every frame instead of allocating one.
/// `region` is the clip-sized buffer the clipped-fill and backdrop helpers reuse.
pub(crate) fn apply_ops_to_scratch<B: PixelBackend + ?Sized>(
    backend: &mut B,
    scratch: &mut [u8],
    region: &mut Vec<u8>,
    width: u32,
    height: u32,
    ops: &[PixelOp<'_>],
) -> Result<(), String> {
    for op in ops {
        match *op {
            PixelOp::FillRoundedRect { outer, hole, color } => {
                backend.fill_rounded_rect(scratch, width, height, outer, hole, color)?;
            }
            PixelOp::Blur { radius } => backend.blur_rgba(scratch, width, height, radius)?,
            PixelOp::FillRoundedRectClipped {
                outer,
                hole,
                color,
                clip,
            } => fill_clipped_cpu(
                backend, region, scratch, width, height, outer, hole, color, clip,
            )?,
            PixelOp::BackdropBlur {
                clip,
                node,
                corner,
                radius,
            } => backdrop_blur_into(
                backend, region, scratch, width, height, clip, node, corner, radius,
            )?,
            blend @ (PixelOp::BlendMask { .. } | PixelOp::BlendImage { .. }) => {
                composite_cpu(scratch, width, height, blend)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_length_overflow_is_rejected_not_wrapped() {
        assert_eq!(rgba_len(u32::MAX, u32::MAX), None);
        assert_eq!(rgba_len(2, 3), Some(24));
        // An overflowing frame is an error, never a silent no-op or a wrapped length check.
        let mask = [0u8; 1];
        let op = PixelOp::BlendMask {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            mask: &mask,
            color: [255, 255, 255, 255],
        };
        assert!(composite_cpu(&mut [0u8; 4], u32::MAX, u32::MAX, op).is_err());
        assert!(composite_cpu(&mut [0u8; 8], 1, 1, op).is_err());
    }

    #[test]
    fn non_premultiplied_blend_image_source_is_clamped_not_wrapped() {
        // Channel 200 > alpha 100 is out of range; unclamped it wrapped to 99 after adding 155.
        let mut dst = [255u8, 255, 255, 255];
        blend_image_span(&mut dst, &[200, 0, 0, 100]);
        assert_eq!(dst, [255, 155, 155, 255]);
    }

    #[test]
    fn extreme_node_origin_does_not_overflow_the_shape_test() {
        // `px - x` in i32 overflowed for an origin on the far side of the range.
        assert!(!inside_node_shape(i32::MAX, 0, (i32::MIN, 0, 10, 10), 0));
        assert!(!inside_node_shape(i32::MIN, 0, (i32::MAX, 0, 10, 10), 0));
        assert_eq!(
            node_row_span(0, i32::MIN, 4, (0, i32::MAX, 10, 10), 0),
            None
        );
    }

    #[test]
    fn setting_values_parse_case_insensitively_and_default_to_cpu() {
        assert_eq!(
            RenderAcceleration::from_setting("GPU"),
            RenderAcceleration::Gpu
        );
        assert_eq!(
            RenderAcceleration::from_setting(" gpu "),
            RenderAcceleration::Gpu
        );
        assert_eq!(
            RenderAcceleration::from_setting("cpu"),
            RenderAcceleration::Cpu
        );
        assert_eq!(
            RenderAcceleration::from_setting("vulkan"),
            RenderAcceleration::Cpu
        );
        assert_eq!(RenderAcceleration::Gpu.as_setting(), "gpu");
    }

    #[test]
    fn inline_mask_alpha_matches_the_table_for_every_coverage() {
        for color in [[200, 10, 90, 180], [0, 0, 0, 255], [9, 8, 7, 1]] {
            let table = mask_alpha_lut(color);
            let mask: Vec<u8> = (0..=255u8).collect();
            let mut via_table = vec![40u8; 256 * 4];
            let mut inline = via_table.clone();
            blend_mask_span_with(&mut via_table, &mask, color, Some(&table));
            blend_mask_span_with(&mut inline, &mask, color, None);
            assert_eq!(inline, via_table, "colour {color:?}");
        }
    }

    #[test]
    fn small_and_large_masks_composite_identically() {
        // A 4x4 mask (16 px) takes the inline path; a 32x16 mask (512 px) builds the table.
        for (w, h) in [(4u32, 4u32), (32, 16)] {
            let (fw, fh) = (40u32, 20u32);
            let color = [30, 200, 60, 128];
            let mask: Vec<u8> = (0..w * h).map(|i| (i * 37 % 256) as u8).collect();
            let start: Vec<u8> = (0..fw * fh * 4).map(|i| (i * 11 % 253) as u8).collect();
            let mut got = start.clone();
            composite_cpu(
                &mut got,
                fw,
                fh,
                PixelOp::BlendMask {
                    x: 2,
                    y: 3,
                    width: w,
                    height: h,
                    mask: &mask,
                    color,
                },
            )
            .expect("mask");
            let mut want = start;
            let table = mask_alpha_lut(color);
            for row in 0..h as usize {
                let base = (3 + row) * fw as usize * 4 + 2 * 4;
                blend_mask_span_with(
                    &mut want[base..base + w as usize * 4],
                    &mask[row * w as usize..(row + 1) * w as usize],
                    color,
                    Some(&table),
                );
            }
            assert_eq!(got, want, "mask {w}x{h}");
        }
    }

    #[test]
    fn radius_is_clamped_and_stroke_inset_shrinks_the_corner() {
        let rect = RoundedRect {
            x: 2,
            y: 3,
            width: 10,
            height: 6,
            radius: 9,
        };
        assert_eq!(rect.normalized().radius, 3);
        let inner = rect.normalized().inset(1);
        assert_eq!(
            inner,
            RoundedRect {
                x: 3,
                y: 4,
                width: 8,
                height: 4,
                radius: 2
            }
        );
    }

    /// CPU-only backend: the default `paint_batch` runs its blend ops through `composite_cpu`.
    struct Cpu;

    impl PixelBackend for Cpu {
        fn blur_rgba(&mut self, _: &mut [u8], _: u32, _: u32, _: f32) -> Result<(), String> {
            Ok(())
        }

        fn fill_rounded_rect(
            &mut self,
            _: &mut [u8],
            _: u32,
            _: u32,
            _: RoundedRect,
            _: Option<RoundedRect>,
            _: [u8; 4],
        ) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn blend_mask_tints_coverage_and_skips_pixels_outside_the_frame() {
        // Three opaque grey pixels. The mask starts one column left of the frame, so its first
        // column is skipped and its second column (coverage 128) lands on pixel 0.
        let mut frame = [100, 100, 100, 255, 100, 100, 100, 255, 100, 100, 100, 255];
        let op = PixelOp::BlendMask {
            x: -1,
            y: 0,
            width: 2,
            height: 1,
            mask: &[255, 128],
            color: [200, 0, 0, 255],
        };
        Cpu.paint_batch(&mut frame, 3, 1, &[op])
            .expect("mask blends");
        assert_eq!(&frame[0..4], &[150, 50, 50, 255]);
        assert_eq!(&frame[4..], &[100, 100, 100, 255, 100, 100, 100, 255]);
    }

    /// The float rule the integer spans replaced, per pixel.
    fn float_composite(
        pixels: &mut [u8],
        width: u32,
        op: PixelOp<'_>,
        x: i32,
        y: i32,
        rect_w: u32,
        rect_h: u32,
    ) {
        for row in 0..rect_h {
            for col in 0..rect_w {
                let (fx, fy) = (x + col as i32, y + row as i32);
                if fx < 0
                    || fy < 0
                    || fx >= width as i32
                    || fy >= (pixels.len() / 4 / width as usize) as i32
                {
                    continue;
                }
                let s = (row * rect_w + col) as usize;
                let i = (fy as usize * width as usize + fx as usize) * 4;
                let dst = &mut pixels[i..i + 4];
                match op {
                    PixelOp::BlendMask { mask, color, .. } => {
                        let a = f32::from(color[3]) * f32::from(mask[s]) / 65_025.0;
                        for c in 0..3 {
                            dst[c] = (f32::from(color[c]) * a + f32::from(dst[c]) * (1.0 - a))
                                .round() as u8;
                        }
                        dst[3] = (a * 255.0 + f32::from(dst[3]) * (1.0 - a)).round() as u8;
                    }
                    PixelOp::BlendImage { rgba, .. } => {
                        let src = &rgba[s * 4..s * 4 + 4];
                        let a = f32::from(src[3]) / 255.0;
                        for c in 0..3 {
                            dst[c] =
                                (f32::from(src[c]) + f32::from(dst[c]) * (1.0 - a)).round() as u8;
                        }
                        dst[3] = (f32::from(src[3]) + f32::from(dst[3]) * (1.0 - a)).round() as u8;
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn integer_blend_spans_stay_within_one_level_of_the_float_rule() {
        let (width, height) = (23_u32, 17_u32);
        let base: Vec<u8> = (0..width * height * 4)
            .map(|i| (i * 37 % 256) as u8)
            .collect();
        let mask: Vec<u8> = (0..12 * 9).map(|i| (i * 29 % 256) as u8).collect();
        let rgba: Vec<u8> = (0..12 * 9)
            .flat_map(|i| {
                let a = (i * 53 % 256) as u8;
                [a / 2, (a / 3), (a / 5), a]
            })
            .collect();
        for (x, y) in [(-4, -3), (0, 0), (15, 10), (20, 14), (-20, 5)] {
            for color in [[200, 10, 90, 255], [30, 200, 60, 128], [0, 0, 0, 1]] {
                let op = PixelOp::BlendMask {
                    x,
                    y,
                    width: 12,
                    height: 9,
                    mask: &mask,
                    color,
                };
                let mut got = base.clone();
                composite_cpu(&mut got, width, height, op).expect("mask");
                let mut want = base.clone();
                float_composite(&mut want, width, op, x, y, 12, 9);
                for (g, w) in got.iter().zip(&want) {
                    assert!(
                        g.abs_diff(*w) <= 1,
                        "mask at {x},{y} colour {color:?}: {g} vs {w}"
                    );
                }
            }
            let op = PixelOp::BlendImage {
                x,
                y,
                width: 12,
                height: 9,
                rgba: &rgba,
            };
            let mut got = base.clone();
            composite_cpu(&mut got, width, height, op).expect("image");
            let mut want = base.clone();
            float_composite(&mut want, width, op, x, y, 12, 9);
            for (g, w) in got.iter().zip(&want) {
                assert!(g.abs_diff(*w) <= 1, "image at {x},{y}: {g} vs {w}");
            }
        }
    }

    #[test]
    fn blend_image_is_premultiplied_source_over() {
        let mut frame = [0, 0, 0, 255, 0, 0, 0, 255];
        let op = PixelOp::BlendImage {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            rgba: &[128, 0, 0, 128],
        };
        Cpu.paint_batch(&mut frame, 2, 1, &[op])
            .expect("image blends");
        assert_eq!(&frame[0..4], &[128, 0, 0, 255]);
        assert_eq!(&frame[4..], &[0, 0, 0, 255]);
    }

    #[test]
    fn a_failing_blend_leaves_the_frame_untouched() {
        let mut frame = [9_u8; 8];
        let ops = [
            PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 2,
                    height: 1,
                    radius: 0,
                },
                hole: None,
                color: [1, 2, 3, 255],
            },
            PixelOp::BlendMask {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                mask: &[255],
                color: [0, 0, 0, 255],
            },
        ];
        assert!(Cpu.paint_batch(&mut frame, 2, 1, &ops).is_err());
        assert_eq!(
            frame, [9_u8; 8],
            "an error must not commit the earlier fill"
        );
    }

    /// Deterministic frame contents for the copy-path tests.
    fn patterned_frame(width: u32, height: u32) -> Vec<u8> {
        (0..width as usize * height as usize * 4)
            .map(|i| (i * 37 % 251) as u8)
            .collect()
    }

    /// Asserts that `paint_batch` on a `SoftPixels` gives the bytes of a whole-frame run.
    fn assert_copy_matches_reference(width: u32, height: u32, ops: &[PixelOp<'_>]) {
        let frame = patterned_frame(width, height);
        let mut want = frame.clone();
        let mut region = Vec::new();
        apply_ops_to_scratch(
            &mut crate::soft::SoftPixels::new(),
            &mut want,
            &mut region,
            width,
            height,
            ops,
        )
        .expect("whole-frame reference");
        let mut got = frame;
        crate::soft::SoftPixels::new()
            .paint_batch(&mut got, width, height, ops)
            .expect("copied batch");
        assert_eq!(got, want);
    }

    #[test]
    fn backdrop_batch_copies_only_its_clip_and_matches_the_whole_frame() {
        let ops = [
            PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 1,
                    y: 1,
                    width: 30,
                    height: 20,
                    radius: 6,
                },
                hole: None,
                color: [200, 30, 30, 255],
            },
            PixelOp::BackdropBlur {
                clip: (6, 4, 18, 12),
                node: (9, 6, 12, 9),
                corner: 4,
                radius: 3.0,
            },
            PixelOp::BlendMask {
                x: -2,
                y: 14,
                width: 4,
                height: 3,
                mask: &[255; 12],
                color: [0, 0, 255, 200],
            },
            PixelOp::FillRoundedRectClipped {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 40,
                    height: 30,
                    radius: 8,
                },
                hole: None,
                color: [10, 200, 10, 128],
                clip: (20, 15, 15, 14),
            },
        ];
        assert_copy_matches_reference(40, 30, &ops);
    }

    #[test]
    fn backdrop_footprint_is_the_clip_not_the_frame() {
        let ops = [PixelOp::BackdropBlur {
            clip: (10, 12, 20, 8),
            node: (0, 0, 40, 40),
            corner: 6,
            radius: 4.0,
        }];
        assert_eq!(batch_bounds(64, 48, &ops), Some((10, 12, 30, 20)));
    }

    #[test]
    fn blur_batch_keeps_the_whole_frame_path_and_matches() {
        let ops = [
            PixelOp::BackdropBlur {
                clip: (2, 2, 10, 10),
                node: (2, 2, 10, 10),
                corner: 3,
                radius: 2.0,
            },
            PixelOp::Blur { radius: 2.0 },
        ];
        assert_eq!(batch_bounds(24, 20, &ops), None);
        assert_copy_matches_reference(24, 20, &ops);
    }

    #[test]
    fn noop_and_off_frame_ops_leave_the_frame_as_it_was() {
        let ops = [
            PixelOp::BlendMask {
                x: 100,
                y: 100,
                width: 2,
                height: 2,
                mask: &[9; 4],
                color: [1, 2, 3, 255],
            },
            PixelOp::BackdropBlur {
                clip: (0, 0, 0, 5),
                node: (0, 0, 8, 8),
                corner: 0,
                radius: 2.0,
            },
        ];
        let frame = patterned_frame(8, 8);
        let mut got = frame.clone();
        crate::soft::SoftPixels::new()
            .paint_batch(&mut got, 8, 8, &ops)
            .expect("no-op batch");
        assert_eq!(got, frame);
    }

    #[test]
    fn failing_backdrop_leaves_the_frame_untouched() {
        // The clip (2..10) leaves the 8-pixel frame, so the batch fails after the fill.
        let ops = [
            PixelOp::FillRoundedRect {
                outer: RoundedRect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                    radius: 0,
                },
                hole: None,
                color: [255, 255, 255, 255],
            },
            PixelOp::BackdropBlur {
                clip: (2, 2, 8, 8),
                node: (0, 0, 8, 8),
                corner: 0,
                radius: 2.0,
            },
        ];
        let frame = patterned_frame(8, 8);
        let mut got = frame.clone();
        assert!(
            crate::soft::SoftPixels::new()
                .paint_batch(&mut got, 8, 8, &ops)
                .is_err()
        );
        assert_eq!(got, frame);
    }
}

/// Timed kernel harness: `cargo test -p flamewm-render-core --profile fast kernel_bench -- --ignored --nocapture`.
#[cfg(test)]
mod kernel_bench {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    fn report(name: &str, pixels: usize, iters: usize, mut f: impl FnMut()) {
        for _ in 0..3 {
            f();
        }
        let start = Instant::now();
        for _ in 0..iters {
            f();
        }
        let ns = start.elapsed().as_nanos() as f64;
        println!(
            "KBENCH {name}: {:.3} ns/px",
            ns / (iters as f64 * pixels as f64)
        );
    }

    #[test]
    #[ignore]
    fn kernel_bench() {
        let (w, h) = (480_u32, 270_u32);
        let n = (w * h) as usize;
        let mut seed = 0x9e37_79b9_u32;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let mask: Vec<u8> = (0..n)
            .map(|_| match rnd() % 4 {
                0 => 0,
                1 => 255,
                _ => (rnd() % 256) as u8,
            })
            .collect();
        let rgba: Vec<u8> = (0..n)
            .flat_map(|_| {
                let a = match rnd() % 4 {
                    0 => 0,
                    1 => 255,
                    _ => (rnd() % 256) as u8,
                };
                [a / 2, a / 3, a / 5, a]
            })
            .collect();
        let mut frame = vec![0x40_u8; n * 4];
        let color = [200, 10, 90, 180];
        report("blend_mask_span", n, 200, || {
            blend_mask_span(black_box(&mut frame), black_box(&mask), color);
        });
        report("blend_image_span", n, 200, || {
            blend_image_span(black_box(&mut frame), black_box(&rgba));
        });
        report("composite_cpu_mask_full_frame", n, 100, || {
            composite_cpu(
                black_box(&mut frame),
                w,
                h,
                PixelOp::BlendMask {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                    mask: &mask,
                    color,
                },
            )
            .expect("mask");
        });
        let mut blur_buf = frame.clone();
        let mut scratch = flamewm_image_core::blur::BlurScratch::new();
        report("gaussian_blur_r8", n, 20, || {
            flamewm_image_core::blur::gaussian_blur_rgba_with(
                &mut scratch,
                black_box(&mut blur_buf),
                w,
                h,
                8.0,
            )
            .expect("blur");
        });
        report("gaussian_blur_r24_downscaled", n, 20, || {
            flamewm_image_core::blur::gaussian_blur_rgba_with(
                &mut scratch,
                black_box(&mut blur_buf),
                w,
                h,
                24.0,
            )
            .expect("blur");
        });
        let mut back = crate::soft::SoftPixels::new();
        report("backdrop_blur_cpu_node_full", n, 20, || {
            backdrop_blur_cpu(
                &mut back,
                black_box(&mut frame),
                w,
                h,
                (0, 0, w, h),
                (0, 0, w, h),
                12,
                16.0,
            )
            .expect("backdrop");
        });
        let mut fill_frame = vec![0_u8; 1920 * 1080 * 4];
        report("fill_rounded_rect_cpu_1920x1080", 1920 * 1080, 3, || {
            crate::soft::fill_rounded_rect_cpu(
                black_box(&mut fill_frame),
                1920,
                1080,
                RoundedRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                    radius: 12,
                },
                None,
                color,
            )
            .expect("fill");
        });
    }
}

#[cfg(test)]
mod node_row_span_golden {
    use super::*;

    /// Old per-pixel loop, kept as the reference the row-span path must match.
    fn reference_spans(
        clip: (i32, i32, u32, u32),
        node: (i32, i32, u32, u32),
        corner: u32,
    ) -> Vec<(i32, i32)> {
        let (x, y, w, h) = clip;
        let mut out = Vec::new();
        for row in 0..h as i32 {
            for col in 0..w as i32 {
                if inside_node_shape(x + col, y + row, node, corner) {
                    out.push((x + col, y + row));
                }
            }
        }
        out
    }

    fn fast_spans(
        clip: (i32, i32, u32, u32),
        node: (i32, i32, u32, u32),
        corner: u32,
    ) -> Vec<(i32, i32)> {
        let (x, y, w, h) = clip;
        let mut out = Vec::new();
        for row in 0..h as i32 {
            if let Some((first, last)) = node_row_span(x, y + row, w, node, corner) {
                for col in first..last {
                    out.push((x + col as i32, y + row));
                }
            }
        }
        out
    }

    #[test]
    fn row_span_matches_per_pixel_shape_on_random_nodes() {
        let mut seed = 0x1234_5678_u32;
        let mut rnd = move |m: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % m
        };
        for _ in 0..4000 {
            let node = (
                rnd(200) as i32 - 60,
                rnd(200) as i32 - 60,
                1 + rnd(180),
                1 + rnd(180),
            );
            let corner = rnd(120);
            let clip = (
                rnd(120) as i32 - 20,
                rnd(120) as i32 - 20,
                1 + rnd(150),
                1 + rnd(150),
            );
            assert_eq!(
                fast_spans(clip, node, corner),
                reference_spans(clip, node, corner),
                "node {node:?} corner {corner} clip {clip:?}"
            );
        }
    }

    #[test]
    fn row_span_matches_per_pixel_shape_at_every_boundary() {
        // Nodes whose edges, corners and clamped radii all sit on pixel boundaries, each with
        // clips that cover the node and clips that cut through it.
        let nodes: [(i32, i32, u32, u32); 6] = [
            (0, 0, 1, 1),
            (0, 0, 2, 2),
            (3, -2, 7, 5),
            (0, 0, 30, 12),
            (-5, -5, 40, 40),
            (4, 4, 9, 20),
        ];
        for node in nodes {
            let (nx, ny, nw, nh) = node;
            let clips = [
                (nx - 2, ny - 2, nw + 4, nh + 4),
                (nx, ny, nw, nh),
                (nx + 1, ny, nw.saturating_sub(1).max(1), nh),
                (nx, ny + 1, nw, nh.saturating_sub(2).max(1)),
                (nx - 1, ny - 1, 2, 2),
            ];
            for radius in [0_u32, 1, 2, 3, 4, 6, 9, 20, 100] {
                for clip in clips {
                    assert_eq!(
                        fast_spans(clip, node, radius),
                        reference_spans(clip, node, radius),
                        "node {node:?} radius {radius} clip {clip:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn corner_rows_are_the_exact_chords() {
        // Radius 4 on a 10x10 node: row 0 is the chord 2..8, rows 4 and 5 are full width.
        let node = (0, 0, 10, 10);
        assert_eq!(node_row_span(0, 0, 10, node, 4), Some((2, 8)));
        assert_eq!(node_row_span(0, 9, 10, node, 4), Some((2, 8)));
        assert_eq!(node_row_span(0, 4, 10, node, 4), Some((0, 10)));
        assert_eq!(node_row_span(0, 0, 1, node, 4), None);
    }

    #[test]
    fn oversized_radius_clamps_to_half_the_short_side() {
        // A 6x4 node with radius 100 uses radius 2: its top row is a radius-2 chord.
        assert_eq!(node_row_span(0, 0, 6, (0, 0, 6, 4), 100), Some((1, 5)));
        assert_eq!(node_row_span(0, 1, 6, (0, 0, 6, 4), 100), Some((0, 6)));
    }

    #[test]
    fn clip_window_cuts_the_chord() {
        // Columns 2..=4 of the chord 2..8 fall inside the clip, so the span is clip-local.
        assert_eq!(node_row_span(2, 0, 3, (0, 0, 10, 10), 4), Some((0, 3)));
        // A clip left of the chord holds no inside pixel on row 0.
        assert_eq!(node_row_span(0, 0, 2, (0, 0, 10, 10), 4), None);
    }

    #[test]
    fn rows_outside_the_node_miss() {
        let node = (10, 10, 8, 6);
        assert_eq!(node_row_span(0, 9, 30, node, 0), None);
        assert_eq!(node_row_span(0, 15, 30, node, 0), Some((10, 18)));
        assert_eq!(node_row_span(0, 16, 30, node, 0), None);
    }
}

#[cfg(test)]
mod node_row_span_ab {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    /// Same-process A/B of the backdrop write loop: per-pixel shape test (old) vs row span (new).
    #[test]
    #[ignore]
    fn backdrop_write_loop_ab() {
        let (w, h) = (480_u32, 270_u32);
        let node = (0, 0, w, h);
        let corner = 12;
        let region = vec![7_u8; (w * h * 4) as usize];
        let stride = w as usize * 4;
        let mut frame = vec![0_u8; stride * h as usize];
        for round in 0..2 {
            for variant in ["per_pixel", "row_span"] {
                let start = Instant::now();
                for _ in 0..50 {
                    for row in 0..h as i32 {
                        if variant == "per_pixel" {
                            for col in 0..w as i32 {
                                if !inside_node_shape(col, row, node, corner) {
                                    continue;
                                }
                                let s = (row as usize * w as usize + col as usize) * 4;
                                let d = row as usize * stride + col as usize * 4;
                                frame[d..d + 3].copy_from_slice(&region[s..s + 3]);
                                frame[d + 3] = 255;
                            }
                        } else if let Some((f, l)) = node_row_span(0, row, w, node, corner) {
                            for col in f..l {
                                let s = (row as usize * w as usize + col as usize) * 4;
                                let d = row as usize * stride + col as usize * 4;
                                frame[d..d + 3].copy_from_slice(&region[s..s + 3]);
                                frame[d + 3] = 255;
                            }
                        }
                    }
                }
                black_box(&frame);
                println!(
                    "KAB round {round} {variant}: {:.3} ns/px",
                    start.elapsed().as_nanos() as f64 / (50.0 * (w * h) as f64)
                );
            }
        }
    }
}
