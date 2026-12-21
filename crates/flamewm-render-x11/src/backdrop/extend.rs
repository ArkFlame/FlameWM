/// Root-space rect the wallpaper is actually composed from: the intersection of `rect` with
/// the root bounds, or a 1x1 anchor at the nearest root pixel when `rect` lies fully outside.
/// The result is always non-empty and inside the root, so the compose never misses.
#[must_use]
pub fn root_anchor_rect(rect: (i32, i32, u32, u32), root: (u32, u32)) -> (i32, i32, u32, u32) {
    let (rx, ry, w, h) = (
        i64::from(rect.0),
        i64::from(rect.1),
        i64::from(rect.2),
        i64::from(rect.3),
    );
    let (root_w, root_h) = (i64::from(root.0.max(1)), i64::from(root.1.max(1)));
    let (x0, y0) = (rx.max(0), ry.max(0));
    let (x1, y1) = ((rx + w).min(root_w), (ry + h).min(root_h));
    if x0 < x1 && y0 < y1 {
        return (x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32);
    }
    let (ax, ay) = (rx.clamp(0, root_w - 1), ry.clamp(0, root_h - 1));
    (ax as i32, ay as i32, 1, 1)
}

/// Largest RGBA buffer `edge_extend_rgba` will allocate (a 8192x8192 window).
const MAX_EXTEND_BYTES: usize = 8192 * 8192 * 4;

/// Fills a `win_w`x`win_h` RGBA buffer from `src` (`src_w`x`src_h`). Window pixel `(i, j)` reads
/// source pixel `(i + shift.0, j + shift.1)`, clamped to the source edge, so out-of-source
/// regions replicate the nearest wallpaper edge and never come out as opaque black.
#[must_use]
pub fn edge_extend_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    shift: (i64, i64),
    win: (u32, u32),
) -> Vec<u8> {
    let (sw, sh) = (i64::from(src_w.max(1)), i64::from(src_h.max(1)));
    // u32 products overflow on hostile sizes; an oversized window yields no pixels, not a panic.
    let Some(len) = (win.0 as usize)
        .checked_mul(win.1 as usize)
        .and_then(|px| px.checked_mul(4))
        .filter(|&len| len <= MAX_EXTEND_BYTES)
    else {
        return Vec::new();
    };
    let mut out = vec![0u8; len];
    if win.0 == 0 || src.len() < (sw * sh * 4) as usize {
        return out;
    }
    // The x clamp depends only on the column, not on the row: resolve each column's source
    // byte offset once instead of per pixel.
    let cols: Vec<usize> = (0..win.0 as i64)
        .map(|i| (i + shift.0).clamp(0, sw - 1) as usize * 4)
        .collect();
    for (j, row) in out.chunks_exact_mut(win.0 as usize * 4).enumerate() {
        let sy = (j as i64 + shift.1).clamp(0, sh - 1) as usize;
        let src_row = &src[sy * sw as usize * 4..(sy + 1) * sw as usize * 4];
        for (px, &off) in row.as_chunks_mut::<4>().0.iter_mut().zip(&cols) {
            px.copy_from_slice(&src_row[off..off + 4]);
        }
    }
    out
}

/// Source index for destination index `i` when a `n`-long source sits at `origin` in the
/// destination. Positions outside the source reflect back across the nearest edge (period `2n`),
/// so a grown strip continues the existing content with no seam and no black.
#[must_use]
pub fn mirror_index(i: i64, origin: i64, n: i64) -> usize {
    if n <= 1 {
        return 0;
    }
    let u = (i - origin).rem_euclid(2 * n);
    let idx = if u < n { u } else { 2 * n - 1 - u };
    idx as usize
}

/// Mirror-extends a `src_w`x`src_h` ARGB snapshot over a `dst_w`x`dst_h` canvas. The snapshot's
/// top-left lands at `origin`; every other pixel is the reflected snapshot, so growing the window
/// right/bottom (origin 0) or left/top (origin = the snapshot's offset) keeps the join seamless.
#[must_use]
pub fn mirror_extend_argb(
    src: &[u32],
    src_w: u32,
    src_h: u32,
    dst: (u32, u32),
    origin: (i64, i64),
) -> Vec<u32> {
    mirror_extend_argb_rect(src, src_w, src_h, origin, (0, 0, dst.0, dst.1))
}

/// [`mirror_extend_argb`] for one destination sub-rect `(x, y, w, h)`.
///
/// Every destination pixel maps to a source pixel from its own coordinates and `origin` alone, so a
/// sub-rect holds exactly the pixels the full call would place there. An interactive resize fills
/// only the strips it grew instead of rebuilding the whole window-sized canvas.
#[must_use]
pub fn mirror_extend_argb_rect(
    src: &[u32],
    src_w: u32,
    src_h: u32,
    origin: (i64, i64),
    rect: (u32, u32, u32, u32),
) -> Vec<u32> {
    let (sw, sh) = (i64::from(src_w), i64::from(src_h));
    let (x0, y0, w, h) = rect;
    let mut out = vec![0u32; w as usize * h as usize];
    if sw == 0 || sh == 0 || w == 0 || h == 0 || src.len() < (sw * sh) as usize {
        return out;
    }
    // Every row maps the same destination columns, so resolve them once instead of running
    // the mirror arithmetic per pixel per row.
    let cols: Vec<usize> = (0..w as i64)
        .map(|i| mirror_index(x0 as i64 + i, origin.0, sw))
        .collect();
    for (j, row) in out.chunks_exact_mut(w as usize).enumerate() {
        let sy = mirror_index(y0 as i64 + j as i64, origin.1, sh);
        let src_row = &src[sy * sw as usize..(sy + 1) * sw as usize];
        for (px, &sx) in row.iter_mut().zip(&cols) {
            *px = src_row[sx];
        }
    }
    out
}
