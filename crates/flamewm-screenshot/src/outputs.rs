//! Where the Wayland outputs sit in X root space, and how root rectangles map onto one output's
//! frame or onto a canvas of every output. Root coordinates are the compositor's logical layout, so
//! a root rectangle is translated by a grid's origin and scaled by its pixel density.
//! Pure arithmetic over the layout that the screencopy session reports; unit-tested without a
//! compositor.

use crate::capture::{Image, Rect, bounded_frame_len};
use crate::region::scale_rect;
use std::cmp::Reverse;
use std::time::Instant;

/// One advertised output. `rect` is its logical position and size in root space. `scale` is the
/// integer `wl_output` scale, which rounds a fractional scale up: it picks the canvas density only,
/// and the real frame size always comes from the capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    pub rect: Rect,
    pub scale: u32,
}

impl Output {
    /// True until the compositor has reported this output's mode.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rect.w == 0 || self.rect.h == 0
    }
}

/// A pixel grid covering `rect` of root space. `px` is the size of the frame that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub rect: Rect,
    pub px: (u32, u32),
}

/// The grid covering every non-empty output, at the densest output's scale so that no output is
/// downsampled. `None` when no output reported a mode.
#[must_use]
pub fn canvas(outputs: &[Output]) -> Option<Grid> {
    // Edges as (left, top, right, bottom) in i64 so that far-apart outputs cannot overflow.
    let mut edges: Option<(i64, i64, i64, i64)> = None;
    let mut scale = 1;
    for output in outputs.iter().filter(|output| !output.is_empty()) {
        let rect = output.rect;
        let (left, top) = (i64::from(rect.x), i64::from(rect.y));
        let right = left + i64::from(rect.w);
        let bottom = top + i64::from(rect.h);
        edges = Some(match edges {
            None => (left, top, right, bottom),
            Some((l, t, r, b)) => (l.min(left), t.min(top), r.max(right), b.max(bottom)),
        });
        scale = scale.max(output.scale.max(1));
    }
    let (left, top, right, bottom) = edges?;
    let w = u32::try_from(right - left).ok()?;
    let h = u32::try_from(bottom - top).ok()?;
    Some(Grid {
        rect: Rect {
            x: i32::try_from(left).ok()?,
            y: i32::try_from(top).ok()?,
            w,
            h,
        },
        px: (w.checked_mul(scale)?, h.checked_mul(scale)?),
    })
}

/// Index of the output that holds the most of `rect`, the first one on a tie. `None` when no output
/// overlaps `rect`.
#[must_use]
pub fn index_for_rect(outputs: &[Output], rect: Rect) -> Option<usize> {
    outputs
        .iter()
        .enumerate()
        .filter_map(|(index, output)| {
            let overlap = output.rect.intersect(rect)?;
            Some((u64::from(overlap.w) * u64::from(overlap.h), index))
        })
        .max_by_key(|&(area, index)| (area, Reverse(index)))
        .map(|(_, index)| index)
}

/// `rect` with `origin` as the new zero point.
fn relative(rect: Rect, origin: Rect) -> Rect {
    Rect {
        x: rect.x.saturating_sub(origin.x),
        y: rect.y.saturating_sub(origin.y),
        ..rect
    }
}

/// Maps a root-space rectangle onto the pixels of `grid`, rounding outward so every selected pixel is
/// covered.
#[must_use]
pub fn root_to_px(grid: Grid, rect: Rect) -> Rect {
    scale_rect(
        relative(rect, grid.rect),
        (grid.rect.w, grid.rect.h),
        grid.px,
    )
}

/// Maps a pixel rectangle of `grid`'s frame back into root space, rounding outward.
#[must_use]
pub fn px_to_root(grid: Grid, px: Rect) -> Rect {
    let local = scale_rect(px, grid.px, (grid.rect.w, grid.rect.h));
    Rect {
        x: local.x.saturating_add(grid.rect.x),
        y: local.y.saturating_add(grid.rect.y),
        ..local
    }
}

/// Frame size for `region` joined from the `touched` outputs, each given as its grid. Each axis
/// takes the densest output's pixels per root unit, so no output is downsampled. `None` on
/// overflow.
#[must_use]
pub fn joined_px(region: Rect, touched: &[(usize, Grid)]) -> Option<(u32, u32)> {
    // Densities as (pixels, logical units), compared by cross-multiplication.
    let (mut densest_w, mut densest_h) = ((0_u64, 1_u64), (0_u64, 1_u64));
    for (_, grid) in touched {
        let (px_w, px_h) = (u64::from(grid.px.0), u64::from(grid.px.1));
        let (log_w, log_h) = (u64::from(grid.rect.w), u64::from(grid.rect.h));
        if px_w * densest_w.1 > densest_w.0 * log_w {
            densest_w = (px_w, log_w);
        }
        if px_h * densest_h.1 > densest_h.0 * log_h {
            densest_h = (px_h, log_h);
        }
    }
    let scale = |len: u32, (px, logical): (u64, u64)| {
        u32::try_from((u64::from(len) * px).div_ceil(logical)).ok()
    };
    Some((scale(region.w, densest_w)?, scale(region.h, densest_h)?))
}

/// The part of root-space `region` that `output` shows: the shared rectangle in root space, and
/// the same rectangle in the output's own pixels, clamped to its frame. `None` when they do not
/// overlap.
#[must_use]
pub fn part_of(output: Grid, region: Rect) -> Option<(Rect, Rect)> {
    let share = output.rect.intersect(region)?;
    let frame = Rect {
        x: 0,
        y: 0,
        w: output.px.0,
        h: output.px.1,
    };
    let px = root_to_px(output, share).intersect(frame)?;
    Some((share, px))
}

/// Joins the captured `parts` into one frame covering `canvas`. Pixels that no part covers stay black.
/// A part whose size matches its slot is copied row by row, and any other part is sampled
/// nearest-neighbour. `None` when the canvas exceeds the raw-frame size limit.
#[must_use]
pub fn compose(canvas: Grid, parts: &[(Grid, Image)]) -> Option<Image> {
    let (width, height) = canvas.px;
    let stride = (width as usize).checked_mul(4)?;
    let len = bounded_frame_len(stride, height).ok()?;
    let mut rgba = [0_u8, 0, 0, 0xff].repeat(len / 4);
    for (grid, image) in parts {
        blit(&mut rgba, canvas.px, root_to_px(canvas, grid.rect), image);
    }
    Some(Image {
        width,
        height,
        rgba,
        captured_at: Instant::now(),
    })
}

/// Writes `src` into the `slot` of an RGBA canvas of `canvas_px`. A slot that leaves the canvas is
/// skipped rather than written past its edge.
fn blit(rgba: &mut [u8], (canvas_w, canvas_h): (u32, u32), slot: Rect, src: &Image) {
    let fits = slot.x >= 0
        && slot.y >= 0
        && i64::from(slot.x) + i64::from(slot.w) <= i64::from(canvas_w)
        && i64::from(slot.y) + i64::from(slot.h) <= i64::from(canvas_h);
    let (sw, sh) = (src.width as usize, src.height as usize);
    let well_formed = sw > 0 && sh > 0 && src.rgba.len() == sw * sh * 4;
    if !fits || slot.w == 0 || slot.h == 0 || !well_formed {
        return;
    }
    let (w, h) = (slot.w as usize, slot.h as usize);
    let canvas_stride = canvas_w as usize * 4;
    let src_stride = sw * 4;
    let (x0, y0) = (slot.x as usize, slot.y as usize);
    for row in 0..h {
        let src_y = row * sh / h;
        let out = (y0 + row) * canvas_stride + x0 * 4;
        let line = &mut rgba[out..out + w * 4];
        if sw == w {
            line.copy_from_slice(&src.rgba[src_y * src_stride..(src_y + 1) * src_stride]);
        } else {
            for (col, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let at = src_y * src_stride + (col * sw / w) * 4;
                pixel.copy_from_slice(&src.rgba[at..at + 4]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    fn output(x: i32, y: i32, w: u32, h: u32, scale: u32) -> Output {
        Output {
            rect: rect(x, y, w, h),
            scale,
        }
    }

    fn image(width: u32, height: u32, rgba: Vec<u8>) -> Image {
        Image {
            width,
            height,
            rgba,
            captured_at: Instant::now(),
        }
    }

    /// A window on a second output at a non-zero origin maps into that output's frame, not the first.
    #[test]
    fn window_on_second_output_maps_into_that_output_frame() {
        let outputs = [output(0, 0, 1920, 1080, 1), output(1920, 0, 1360, 768, 1)];
        let window = rect(2000, 10, 100, 50);
        assert_eq!(index_for_rect(&outputs, window), Some(1));
        let grid = Grid {
            rect: outputs[1].rect,
            px: (1360, 768),
        };
        assert_eq!(root_to_px(grid, window), rect(80, 10, 100, 50));
        // The same window on a 2x output is doubled and still offset by that output's origin.
        let scaled = Grid {
            rect: rect(1920, 0, 1360, 768),
            px: (2720, 1536),
        };
        assert_eq!(root_to_px(scaled, window), rect(160, 20, 200, 100));
    }

    /// A 1.5x output reports 2560x1440 pixels over a 1707x960 logical size: the window maps by the
    /// logical size, not by the rounded-up integer scale (which would double it to 2000).
    /// 1000 * 2560 / 1707 = 1499.7 and 1100 * 2560 / 1707 = 1649.7, rounded outward to 1499..1650.
    #[test]
    fn window_on_a_fractionally_scaled_output_maps_by_its_logical_size() {
        let grid = Grid {
            rect: rect(0, 0, 1707, 960),
            px: (2560, 1440),
        };
        assert_eq!(
            root_to_px(grid, rect(1000, 0, 100, 50)),
            rect(1499, 0, 151, 75)
        );
    }

    #[test]
    fn overlap_picks_the_output_holding_most_of_the_rect_and_none_when_apart() {
        let outputs = [output(0, 0, 100, 100, 1), output(100, 0, 100, 100, 1)];
        assert_eq!(index_for_rect(&outputs, rect(90, 0, 30, 10)), Some(1));
        assert_eq!(index_for_rect(&outputs, rect(90, 0, 20, 10)), Some(0));
        assert_eq!(index_for_rect(&outputs, rect(500, 500, 1, 1)), None);
    }

    /// Negative origins and mixed scales: the canvas is the union at the densest scale.
    #[test]
    fn canvas_joins_outputs_across_a_negative_origin_at_the_densest_scale() {
        let outputs = [output(-1920, 0, 1920, 1080, 1), output(0, 0, 960, 540, 2)];
        let canvas = canvas(&outputs).unwrap();
        assert_eq!(canvas.rect, rect(-1920, 0, 2880, 1080));
        assert_eq!(canvas.px, (5760, 2160));
        assert_eq!(root_to_px(canvas, outputs[0].rect), rect(0, 0, 3840, 2160));
        // The 960x540 output at 2x is 1920x1080 pixels, at the canvas origin's offset.
        assert_eq!(
            root_to_px(canvas, outputs[1].rect),
            rect(3840, 0, 1920, 1080)
        );
        // Canvas pixels map back to root units covering the same area.
        assert_eq!(
            px_to_root(canvas, rect(3840, 0, 1920, 1080)),
            rect(0, 0, 960, 540)
        );
    }

    #[test]
    fn canvas_ignores_outputs_without_a_mode() {
        let outputs = [output(0, 0, 0, 0, 1), output(0, 0, 4, 3, 1)];
        assert_eq!(canvas(&outputs).unwrap().rect, rect(0, 0, 4, 3));
        assert_eq!(canvas(&[output(0, 0, 0, 0, 1)]), None);
    }

    #[test]
    fn compose_places_each_frame_in_its_slot() {
        let left = Grid {
            rect: rect(0, 0, 1, 1),
            px: (1, 1),
        };
        let right = Grid {
            rect: rect(1, 0, 1, 1),
            px: (1, 1),
        };
        let canvas = canvas(&[output(0, 0, 1, 1, 1), output(1, 0, 1, 1, 1)]).unwrap();
        let frame = compose(
            canvas,
            &[
                (left, image(1, 1, vec![10, 20, 30, 255])),
                (right, image(1, 1, vec![40, 50, 60, 255])),
            ],
        )
        .unwrap();
        assert_eq!((frame.width, frame.height), (2, 1));
        assert_eq!(frame.rgba, vec![10, 20, 30, 255, 40, 50, 60, 255]);
    }

    /// A region across a 1x and a 1.5x output is joined at the 1.5x density on both axes.
    #[test]
    fn joined_region_takes_the_densest_output_density() {
        let touched = [
            (
                0,
                Grid {
                    rect: rect(0, 0, 1920, 1080),
                    px: (1920, 1080),
                },
            ),
            (
                1,
                Grid {
                    rect: rect(1920, 0, 1280, 720),
                    px: (1920, 1080),
                },
            ),
        ];
        assert_eq!(
            joined_px(rect(0, 0, 3200, 1080), &touched),
            Some((4800, 1620))
        );
    }

    /// The shared part maps into the 1.5x output's own pixels; an output it misses yields nothing.
    #[test]
    fn part_of_maps_the_shared_rect_into_that_outputs_pixels() {
        let second = Grid {
            rect: rect(1920, 0, 1280, 720),
            px: (1920, 1080),
        };
        assert_eq!(
            part_of(second, rect(1000, 0, 2000, 500)),
            Some((rect(1920, 0, 1080, 500), rect(0, 0, 1620, 750)))
        );
        assert_eq!(part_of(second, rect(0, 0, 1000, 500)), None);
    }

    /// A 1x1 frame in a 2x-scaled slot is sampled into both pixels of that slot.
    #[test]
    fn compose_samples_a_smaller_frame_into_a_larger_slot() {
        let outputs = [output(0, 0, 1, 1, 1), output(1, 0, 1, 1, 2)];
        let canvas = canvas(&outputs).unwrap();
        assert_eq!(canvas.px, (4, 2));
        let small = image(1, 1, vec![9, 9, 9, 255]);
        let big = image(
            2,
            2,
            vec![1, 1, 1, 255, 2, 2, 2, 255, 3, 3, 3, 255, 4, 4, 4, 255],
        );
        let frame = compose(
            canvas,
            &[
                (
                    Grid {
                        rect: outputs[0].rect,
                        px: (1, 1),
                    },
                    small,
                ),
                (
                    Grid {
                        rect: outputs[1].rect,
                        px: (2, 2),
                    },
                    big,
                ),
            ],
        )
        .unwrap();
        let row0 = &frame.rgba[..16];
        assert_eq!(
            row0,
            &[9, 9, 9, 255, 9, 9, 9, 255, 1, 1, 1, 255, 2, 2, 2, 255]
        );
    }
}
