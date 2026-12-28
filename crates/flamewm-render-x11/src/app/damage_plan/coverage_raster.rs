//! Coverage rasterization for stroke and anti-aliased commands, and the strips built from it.

use super::*;

/// One premultiplied RGBA pixel. A straight colour is premultiplied once by its coverage, then
/// composited source-over in command order; a zeroed buffer is the cleared-backbuffer equivalent.
type CoveragePixel = [u8; 4];

fn premultiply(color: Color, coverage: f32) -> CoveragePixel {
    let a = (f32::from(color.a) * coverage.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u8;
    let channel = |value: u8| ((u32::from(value) * u32::from(a) + 127) / 255) as u8;
    [channel(color.r), channel(color.g), channel(color.b), a]
}

fn blend_over(dst: CoveragePixel, src: CoveragePixel) -> CoveragePixel {
    let inv = 255u32 - u32::from(src[3]);
    let mut out = [0u8; 4];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = (u32::from(src[index]) + (u32::from(dst[index]) * inv + 127) / 255).min(255) as u8;
    }
    out
}

struct CoverageBuffer {
    region: PixelRegion,
    /// The region's exclusive right/bottom edges, resolved once: `blend` runs per covered
    /// pixel and used to recompute both saturating adds every time.
    right: i32,
    bottom: i32,
    pixels: Vec<CoveragePixel>,
}

impl CoverageBuffer {
    fn new(region: PixelRegion) -> Self {
        Self {
            region,
            right: region.x.saturating_add(region.width as i32),
            bottom: region.y.saturating_add(region.height as i32),
            pixels: vec![[0u8; 4]; region.area() as usize],
        }
    }

    fn blend(&mut self, x: i32, y: i32, src: CoveragePixel) {
        if x < self.region.x || y < self.region.y || x >= self.right || y >= self.bottom {
            return;
        }
        let index = (y - self.region.y) as usize * self.region.width as usize
            + (x - self.region.x) as usize;
        self.pixels[index] = blend_over(self.pixels[index], src);
    }
}

pub(super) fn bounded_region(region: PixelRegion, viewport: (u32, u32)) -> Option<PixelRegion> {
    // i64 clip arithmetic: `width as i32` / `viewport as i32` wrap to negative above
    // i32::MAX, which would drop a huge rect instead of clipping it to the viewport.
    // x0/y0 come from i32 coords, so they cast back exactly; x1-x0 <= viewport fits u32.
    let x0 = i64::from(region.x).max(0);
    let y0 = i64::from(region.y).max(0);
    let x1 = (i64::from(region.x) + i64::from(region.width)).min(i64::from(viewport.0));
    let y1 = (i64::from(region.y) + i64::from(region.height)).min(i64::from(viewport.1));
    (x1 > x0 && y1 > y0).then_some(PixelRegion {
        x: x0 as i32,
        y: y0 as i32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    })
}

/// Retained clip semantics: a device pixel survives only when it lies wholly inside every clip
/// (the same ceil/floor cut the AA painter applies to runs). `PushClip` rects are scaled first.
/// Fold the whole stack into one inclusive-left/exclusive-right box once per command instead of
/// walking it for every stroke pixel.
fn clip_pixel_bounds(clips: &[Rect]) -> Option<(i32, i32, i32, i32)> {
    if clips.is_empty() {
        return None;
    }
    let (mut left, mut top, mut right, mut bottom) = (i32::MIN, i32::MIN, i32::MAX, i32::MAX);
    for clip in clips {
        left = left.max(clip.x.ceil() as i32);
        top = top.max(clip.y.ceil() as i32);
        right = right.min((clip.x + clip.width).floor() as i32);
        bottom = bottom.min((clip.y + clip.height).floor() as i32);
    }
    Some((left, top, right, bottom))
}

/// Rect-local `((row_lo, row_hi), (col_lo, col_hi))` ranges (`[lo, hi)`) of a rect at `(x, y)` that
/// can land inside `region` and inside the optional clip box `(left, top, right, bottom)`. Everything
/// else is never blended.
/// i64 maths: a huge rect or an extreme origin cannot overflow the bounds.
pub(super) fn visible_extent(
    rect: (i32, i32, u32, u32),
    region: PixelRegion,
    clip: Option<(i32, i32, i32, i32)>,
) -> ((u32, u32), (u32, u32)) {
    let (x, y, width, height) = rect;
    let (mut left, mut top) = (i64::from(region.x), i64::from(region.y));
    let (mut right, mut bottom) = (
        left + i64::from(region.width),
        top + i64::from(region.height),
    );
    if let Some((cl, ct, cr, cb)) = clip {
        left = left.max(i64::from(cl));
        top = top.max(i64::from(ct));
        right = right.min(i64::from(cr));
        bottom = bottom.min(i64::from(cb));
    }
    let span = |origin: i32, lo: i64, hi: i64, len: u32| {
        let shift = |edge: i64| (edge - i64::from(origin)).clamp(0, i64::from(len)) as u32;
        (shift(lo), shift(hi))
    };
    (span(y, top, bottom, height), span(x, left, right, width))
}

/// Whether [`rasterize_coverage`] can model every command: clip pushes and pops plus the two rect
/// primitives whose anti-aliased coverage it reproduces. [`stroke_coverage_xor_into`] checks both
/// lists with this before either is rasterized, so a list with text, a text shadow, an image or a
/// node backdrop never allocates a zero-filled region-sized buffer, not even for its rect-only peer.
fn coverage_rasterizable(commands: &[PaintCommand]) -> bool {
    commands.iter().all(|command| {
        matches!(
            command,
            PaintCommand::PushClip { .. }
                | PaintCommand::PopClip
                | PaintCommand::FillRect { .. }
                | PaintCommand::StrokeRect { .. }
        )
    })
}

/// Rasterizes only the two supported rect primitives into `region`. Every other command is a
/// reason to fall back to the caller's full box, because its pixels cannot be predicted here.
fn rasterize_coverage(
    commands: &[PaintCommand],
    scale: f32,
    region: PixelRegion,
) -> Option<Vec<CoveragePixel>> {
    let mut buffer = CoverageBuffer::new(region);
    let mut clips: Vec<Rect> = Vec::new();
    // One scratch across every command: each row helper clears it, so a command no
    // longer allocates a fresh run buffer per fill or stroke.
    let mut runs = Vec::new();
    for command in commands {
        match command {
            PaintCommand::PushClip { rect } => clips.push(scale_rect(*rect, scale)),
            PaintCommand::PopClip => {
                clips.pop();
            }
            PaintCommand::FillRect {
                rect,
                color,
                radius,
            } => {
                if color.a == 0 {
                    continue;
                }
                let rect = scale_rect(*rect, scale);
                let x = rect.x.round() as i32;
                let y = rect.y.round() as i32;
                let width = rect.width.round().max(0.0) as u32;
                let height = rect.height.round().max(0.0) as u32;
                if width == 0 || height == 0 {
                    continue;
                }
                let radius = clamp_radius(width, height, (*radius * scale).round().max(0.0) as u32);
                // The fill painter converts `partial_fill_clip(part, region)` into an XRectangle
                // with `.round()`, not ceil/floor: a fractional clip keeps column 10 when its
                // left edge is 10.2. Mirroring that here prevents stale columns in the XOR.
                let fill_clip = if clips.is_empty() {
                    None
                } else {
                    match stack_bounds(&clips).and_then(|bounds| intersect(rect, bounds)) {
                        Some(part) => {
                            let left = part.x.round() as i32;
                            let top = part.y.round() as i32;
                            Some((
                                left,
                                top,
                                left.saturating_add(part.width.round() as i32),
                                top.saturating_add(part.height.round() as i32),
                            ))
                        }
                        None => continue,
                    }
                };
                // Rows and columns outside the region or the clip are never blended: skip them before
                // building their runs, so a huge off-window rect costs its visible part only.
                let ((row_lo, row_hi), (col_lo, col_hi)) =
                    visible_extent((x, y, width, height), region, fill_clip);
                for row in row_lo..row_hi {
                    fill_row_runs_into(&mut runs, width, height, radius, row);
                    let py = (i64::from(y) + i64::from(row)) as i32;
                    for (start, len, coverage) in runs.iter().copied() {
                        let src = premultiply(*color, coverage);
                        for col in start.max(col_lo)..start.saturating_add(len).min(col_hi) {
                            let px = (i64::from(x) + i64::from(col)) as i32;
                            buffer.blend(px, py, src);
                        }
                    }
                }
            }
            PaintCommand::StrokeRect {
                rect,
                color,
                width,
                radius,
            } => {
                if color.a == 0 {
                    continue;
                }
                let rect = scale_rect(*rect, scale);
                let x = rect.x.round() as i32;
                let y = rect.y.round() as i32;
                let width_px = rect.width.round().max(0.0) as u32;
                let height = rect.height.round().max(0.0) as u32;
                if width_px == 0 || height == 0 {
                    continue;
                }
                let thickness = (*width * scale).round().clamp(1.0, 8.0) as u32;
                let thickness = thickness.min(width_px / 2).min(height / 2).max(1);
                let radius =
                    clamp_radius(width_px, height, (*radius * scale).round().max(0.0) as u32);
                let clip = clip_pixel_bounds(&clips);
                let ((row_lo, row_hi), (col_lo, col_hi)) =
                    visible_extent((x, y, width_px, height), region, clip);
                for row in row_lo..row_hi {
                    stroke_row_runs_into(&mut runs, width_px, height, radius, thickness, row);
                    let py = (i64::from(y) + i64::from(row)) as i32;
                    for (start, len, coverage) in runs.iter().copied() {
                        let src = premultiply(*color, coverage);
                        for col in start.max(col_lo)..start.saturating_add(len).min(col_hi) {
                            let px = (i64::from(x) + i64::from(col)) as i32;
                            buffer.blend(px, py, src);
                        }
                    }
                }
            }
            _ => return None,
        }
    }
    Some(buffer.pixels)
}

/// Exact device-pixel damage between two paint lists: both are rasterized independently with
/// the same AA coverage and source-over order as the painter, then compared premultiplied channel
/// by channel. Only unequal pixels are emitted as bands; the old-or-new bounding box is never used
/// as a substitute. Toggles need no command pairing, and identical lists damage nothing.
#[cfg(test)]
pub(crate) fn stroke_coverage_xor(
    old: &[PaintCommand],
    new: &[PaintCommand],
    scale: f32,
    region: PixelRegion,
    viewport: (u32, u32),
) -> Option<Vec<PixelRegion>> {
    let mut out = Vec::new();
    stroke_coverage_xor_into(old, new, scale, region, viewport, &mut out)?;
    Some(out)
}

/// [`stroke_coverage_xor`] into a caller-owned buffer: `out` is cleared first and holds exactly the
/// same rects on `Some`. `None` (unsupported command, rasterize failure) leaves `out` empty.
pub(crate) fn stroke_coverage_xor_into(
    old: &[PaintCommand],
    new: &[PaintCommand],
    scale: f32,
    region: PixelRegion,
    viewport: (u32, u32),
    out: &mut Vec<PixelRegion>,
) -> Option<()> {
    out.clear();
    if !(coverage_rasterizable(old) && coverage_rasterizable(new)) {
        return None;
    }
    let Some(region) = bounded_region(region, viewport) else {
        return Some(());
    };
    let old_pixels = rasterize_coverage(old, scale, region)?;
    let new_pixels = rasterize_coverage(new, scale, region)?;
    if old_pixels == new_pixels {
        return Some(());
    }
    // Emit merged horizontal runs, not one 1x1 rect per changed pixel: coalesce_bands then sorts
    // O(runs) bands instead of O(changed pixels) rects, with the same exact pixel union.
    let mut bands = Vec::new();
    let width = region.width as usize;
    for (row, (old_row, new_row)) in old_pixels
        .chunks_exact(width)
        .zip(new_pixels.chunks_exact(width))
        .enumerate()
    {
        let y = region.y.saturating_add(row as i32) as f32;
        let mut col = 0usize;
        while col < width {
            if old_row[col] == new_row[col] {
                col += 1;
                continue;
            }
            let start = col;
            while col < width && old_row[col] != new_row[col] {
                col += 1;
            }
            bands.push(Rect {
                x: region.x.saturating_add(start as i32) as f32,
                y,
                width: (col - start) as f32,
                height: 1.0,
            });
        }
    }
    out.extend(
        coalesce_bands(&bands)
            .into_iter()
            .filter(|rect| rect.width > 0.0 && rect.height > 0.0)
            .map(|rect| PixelRegion {
                x: rect.x as i32,
                y: rect.y as i32,
                width: rect.width as u32,
                height: rect.height as u32,
            }),
    );
    Some(())
}

/// Pushes the conservative device bounds of one changed command, when it has any and they cover
/// pixels. `None` means the command has no bound, so the whole diff cannot be expressed as strips.
fn push_command_bounds(
    rects: &mut Vec<PixelRegion>,
    command: &PaintCommand,
    viewport: (u32, u32),
    scale: f32,
) -> Option<()> {
    let bounds = command_bounds_at(command, viewport, scale)?;
    if bounds.area() > 0 {
        rects.push(bounds);
    }
    Some(())
}

/// Bounds-derived strips for lists the rect rasterizer cannot model: every changed command
/// contributes [`command_bounds_at`], which already covers text rows, text shadows, images and node
/// backdrops, and [`disjoint_union`] coalesces them so no pixel is painted twice. Every changed
/// pixel lies inside its own command's bounds, so the union repaints all damage; pixels inside a
/// bound that did not change are replayed exactly as a full paint would, which keeps the output
/// identical. Only the space between two separated changes is left out, which is the whole point.
///
/// `Some(vec![])` for equal lists. `None` when the diff is not expressible as strips: a changed
/// command without bounds, a changed clip command across different lengths (it re-clips every later
/// command), or more pieces than the exact-strip path can paint disjointly. Callers then keep the
/// planner's single bounded region.
pub(crate) fn command_bounds_strips_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    scale: f32,
    viewport: (u32, u32),
) -> Option<Vec<PixelRegion>> {
    let mut rects = Vec::new();
    if old.len() != new.len() {
        // Index pairing is meaningless once a command was inserted or removed, so every command
        // between the shared prefix and suffix is repainted, changed or not.
        let (old_changed, new_changed) = changed_command_spans(old, new);
        for command in old_changed.iter().chain(new_changed) {
            if matches!(
                command,
                PaintCommand::PushClip { .. } | PaintCommand::PopClip
            ) {
                return None;
            }
            push_command_bounds(&mut rects, command, viewport, scale)?;
        }
    } else {
        for (before, after) in old.iter().zip(new) {
            if before == after {
                continue;
            }
            push_command_bounds(&mut rects, before, viewport, scale)?;
            push_command_bounds(&mut rects, after, viewport, scale)?;
        }
    }
    if rects.is_empty() {
        return Some(Vec::new());
    }
    // `disjoint_union` passes its input through above this cap and for coordinates past i32::MAX;
    // overlapping pieces would blend a translucent region twice, so refuse instead and let the
    // caller paint its single bounded region.
    if rects.len() > TILE_EXACT_MAX_STRIPS
        || rects.iter().any(|rect| {
            i64::from(rect.x) + i64::from(rect.width) > i64::from(i32::MAX)
                || i64::from(rect.y) + i64::from(rect.height) > i64::from(i32::MAX)
        })
    {
        return None;
    }
    // Subtraction can split the inputs into more pieces than the input cap; the exact-strip path
    // cannot paint more than `TILE_EXACT_MAX_STRIPS` disjoint pieces, so refuse those too.
    let pieces = disjoint_union(rects);
    (pieces.len() <= TILE_EXACT_MAX_STRIPS).then_some(pieces)
}

/// Strips covering every pixel a region paint must repaint between `old` and `new`, into a
/// caller-owned buffer. Rect-only lists keep the exact per-pixel XOR of [`stroke_coverage_xor_into`];
/// a list with text, a text shadow, an image or a node backdrop takes the conservative bounds of
/// [`command_bounds_strips_at`] instead of the planner's whole bounding box. `None` leaves `out`
/// empty, which is the planner's cue to paint its bounded region.
pub(crate) fn region_strips_into(
    old: &[PaintCommand],
    new: &[PaintCommand],
    scale: f32,
    region: PixelRegion,
    viewport: (u32, u32),
    out: &mut Vec<PixelRegion>,
) -> Option<()> {
    // A refusal leaves `out` empty and costs no buffer, so the bounds path starts from nothing.
    if stroke_coverage_xor_into(old, new, scale, region, viewport, out).is_some() {
        return Some(());
    }
    out.extend(command_bounds_strips_at(old, new, scale, viewport)?);
    Some(())
}
