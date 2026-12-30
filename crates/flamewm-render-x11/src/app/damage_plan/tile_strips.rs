//! Tile-damage strips: changed-tile search, region subtraction and the exact-strip paint plan.

use super::*;

/// Extra slack around a changed command's bounds, in device pixels. Zero: `command_bounds` already
/// pads every supported command (rect fills and strokes by `reach + 2`, text rows by a full line,
/// shadows by their blur pad), so a second 24 px halo only widened a marquee outline into a solid box.
#[allow(dead_code)]
pub(crate) const TILE_DAMAGE_MARGIN_PX: i32 = 0;

/// Most exact strips the tile path paints directly. Above this the cost model chooses the strategy.
#[allow(dead_code)]
pub(super) const TILE_EXACT_MAX_STRIPS: usize = 64;

/// A tile plan whose exact union covers more than this share of the viewport falls back to Full.
#[allow(dead_code)]
pub(crate) const TILE_DAMAGE_MAX_PERCENT: u64 = 50;

/// Cap on inserted plus removed commands the diff searches for. Above it the planner gives up and
/// the caller repaints Full.
const TILE_DIFF_MAX_EDITS: usize = 1024;

/// Result of the Desktop tile-state plan.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TileDamage {
    /// The rebuilt command list equals the backbuffer's: nothing to paint.
    Empty,
    /// Disjoint device-pixel rects covering every changed tile (plus margin), ready as region clips.
    Strips(Vec<PixelRegion>),
    Full,
}

/// `FLAMEWM_RENDER_TILE_DAMAGE=1` opts in. It only applies where the region path is already enabled
/// (`region_paint_enabled`), so it never widens that gate. Off by default: the tile union is not
/// proven pixel-equal for text and images, so the default stays on the existing planner.
#[allow(dead_code)]
pub(crate) fn tile_damage_enabled(region_enabled: bool, override_value: Option<&str>) -> bool {
    region_enabled && override_value == Some("1")
}

/// Marks, for each list, the commands that are not matched by a longest common subsequence of equal
/// commands. Matched commands appear in the same relative order in both lists, so any pixel outside
/// the unmatched commands' bounds sees the same covering sequence in both. Myers' O((N+M)D) diff
/// over the middle left after trimming the common prefix and suffix; `None` when it needs more
/// than [`TILE_DIFF_MAX_EDITS`] edits.
#[allow(dead_code)]
pub(super) fn unmatched_command_flags(
    old: &[PaintCommand],
    new: &[PaintCommand],
) -> Option<(Vec<bool>, Vec<bool>)> {
    let mut pre = 0;
    while pre < old.len() && pre < new.len() && old[pre] == new[pre] {
        pre += 1;
    }
    let (mut old_end, mut new_end) = (old.len(), new.len());
    while old_end > pre && new_end > pre && old[old_end - 1] == new[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    let a = &old[pre..old_end];
    let b = &new[pre..new_end];
    let (rows, cols) = (a.len(), b.len());
    if rows.abs_diff(cols) > TILE_DIFF_MAX_EDITS {
        return None;
    }
    // Row `d` of `trace` holds the furthest x reached with `d` edits on diagonals
    // k = x - y = 2i - d, for i in 0..=d; it starts at d(d+1)/2.
    let row_start = |d: usize| d * (d + 1) / 2;
    // Whether diagonal `i` of row `d` comes from an insertion (else a removal), and the x there.
    let step = |trace: &[usize], d: usize, i: usize| {
        if d == 0 {
            return (true, 0);
        }
        let prev = &trace[row_start(d - 1)..row_start(d)];
        if i == 0 || (i != d && prev[i - 1] < prev[i]) {
            (true, prev[i])
        } else {
            (false, prev[i - 1] + 1)
        }
    };
    let mut trace = Vec::new();
    let (mut edits, mut diagonal) = 'search: {
        for d in 0..=(rows + cols).min(TILE_DIFF_MAX_EDITS) {
            for i in 0..=d {
                let (_, mut x) = step(&trace, d, i);
                // y = x - k, written to stay unsigned.
                let mut y = x + d - 2 * i;
                while x < rows && y < cols && a[x] == b[y] {
                    x += 1;
                    y += 1;
                }
                trace.push(x);
                if x >= rows && y >= cols {
                    break 'search (d, i);
                }
            }
        }
        return None;
    };
    let mut old_changed = vec![true; old.len()];
    let mut new_changed = vec![true; new.len()];
    old_changed[..pre].fill(false);
    new_changed[..pre].fill(false);
    old_changed[old_end..].fill(false);
    new_changed[new_end..].fill(false);
    // Walk the path back; the snake that ends each step is a run of matched commands.
    loop {
        let (inserted, start) = step(&trace, edits, diagonal);
        for x in start..trace[row_start(edits) + diagonal] {
            old_changed[pre + x] = false;
            new_changed[pre + x + edits - 2 * diagonal] = false;
        }
        if edits == 0 {
            break;
        }
        edits -= 1;
        if !inserted {
            diagonal -= 1;
        }
    }
    Some((old_changed, new_changed))
}

/// Grows `region` by `margin` on every side and clips it to the viewport.
#[allow(dead_code)]
fn grow_region(region: PixelRegion, margin: i32, viewport: (u32, u32)) -> Option<PixelRegion> {
    let margin = i64::from(margin);
    let width = i64::from(region.width) + 2 * margin;
    let height = i64::from(region.height) + 2 * margin;
    if width <= 0 || height <= 0 {
        return None;
    }
    bounded_region(
        PixelRegion {
            x: (i64::from(region.x) - margin).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                as i32,
            y: (i64::from(region.y) - margin).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                as i32,
            width: width.min(i64::from(u32::MAX)) as u32,
            height: height.min(i64::from(u32::MAX)) as u32,
        },
        viewport,
    )
}

/// Appends `a` minus `b` to `out` as at most four disjoint rects: the bands above and below the
/// overlap, then the left and right pieces beside it. Appends `a` unchanged when the two do not
/// intersect.
#[allow(dead_code)]
pub(super) fn subtract_region(a: PixelRegion, b: PixelRegion, out: &mut Vec<PixelRegion>) {
    if a.area() == 0 {
        return;
    }
    // An empty `b` strictly inside `a` satisfies `intersects` (its ends are its
    // origin) yet removes nothing; without this guard the bands below overlap.
    if b.area() == 0 || !a.intersects(b) {
        out.push(a);
        return;
    }
    // i64 ends: `a.x + a.width as i32` overflows for width > i32::MAX (panic in
    // debug, wrapped bands/widths in release), unlike `intersects` above.
    let (ax1, ay1) = (
        i64::from(a.x) + i64::from(a.width),
        i64::from(a.y) + i64::from(a.height),
    );
    let (bx1, by1) = (
        i64::from(b.x) + i64::from(b.width),
        i64::from(b.y) + i64::from(b.height),
    );
    let (ax0, ay0) = (i64::from(a.x), i64::from(a.y));
    let (ix0, iy0) = (ax0.max(i64::from(b.x)), ay0.max(i64::from(b.y)));
    let (ix1, iy1) = (ax1.min(bx1), ay1.min(by1));
    for (x0, y0, x1, y1) in [
        (ax0, ay0, ax1, iy0),
        (ax0, iy1, ax1, ay1),
        (ax0, iy0, ix0, iy1),
        (ix1, iy0, ax1, iy1),
    ] {
        // `disjoint_union` passes through rects whose ends exceed i32, so these
        // conversions hold on that path; the guards keep a direct call safe.
        if x1 > x0
            && y1 > y0
            && let (Ok(x), Ok(y), Ok(width), Ok(height)) = (
                i32::try_from(x0),
                i32::try_from(y0),
                u32::try_from(x1 - x0),
                u32::try_from(y1 - y0),
            )
        {
            out.push(PixelRegion {
                x,
                y,
                width,
                height,
            });
        }
    }
}

/// Exact disjoint decomposition of the union of `rects`. Each new rect contributes only the part no
/// earlier rect covers, so the output covers exactly the union and no pixel is painted twice (a
/// translucent region paint must not blend twice). Unlike a bounding-box merge, two thin outline
/// edges that touch at a corner stay two edges, not the solid box between them.
#[allow(dead_code)]
pub(crate) fn disjoint_union(rects: Vec<PixelRegion>) -> Vec<PixelRegion> {
    // More than 64 pieces cannot be painted by the exact-strip path (see
    // `TILE_EXACT_MAX_STRIPS`). Bound subtraction work here too: callers must
    // fall back to their existing full/approximate plan rather than quadratic work.
    if rects.len() > TILE_EXACT_MAX_STRIPS {
        return rects;
    }
    // A rect ending past i32::MAX cannot be represented exactly as strips;
    // pass through like the over-cap case so callers fall back instead of
    // painting bands from wrapped coordinates.
    if rects.iter().any(|rect| {
        i64::from(rect.x) + i64::from(rect.width) > i64::from(i32::MAX)
            || i64::from(rect.y) + i64::from(rect.height) > i64::from(i32::MAX)
    }) {
        return rects;
    }
    let mut out: Vec<PixelRegion> = Vec::with_capacity(rects.len());
    // Reused across rects so subtraction does not allocate per covering piece.
    let (mut pieces, mut next) = (Vec::new(), Vec::new());
    for rect in rects {
        if rect.area() == 0 {
            continue;
        }
        pieces.clear();
        pieces.push(rect);
        for existing in &out {
            // Pieces lie inside `rect`: a region that misses it cuts none of them.
            if !rect.intersects(*existing) {
                continue;
            }
            next.clear();
            for piece in &pieces {
                subtract_region(*piece, *existing, &mut next);
            }
            std::mem::swap(&mut pieces, &mut next);
            if pieces.is_empty() {
                break;
            }
        }
        out.extend_from_slice(&pieces);
    }
    out
}

/// Exact union of the changed tiles: each changed command's bounds grown by
/// [`TILE_DAMAGE_MARGIN_PX`], clipped to the viewport, as disjoint pieces ([`disjoint_union`]). `Some(vec![])` for equal
/// lists. `None` when the diff is not expressible: a changed clip command, a command without bounds
/// (unsupported or off-viewport), or an LCS over the cap.
#[allow(dead_code)]
pub(crate) fn changed_tile_strips(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
) -> Option<Vec<PixelRegion>> {
    if old == new {
        return Some(Vec::new());
    }
    let (old_changed, new_changed) = unmatched_command_flags(old, new)?;
    let mut rects = Vec::new();
    let changed = old
        .iter()
        .zip(&old_changed)
        .chain(new.iter().zip(&new_changed))
        .filter(|(_, changed)| **changed)
        .map(|(command, _)| command);
    for command in changed {
        if matches!(
            command,
            PaintCommand::PushClip { .. } | PaintCommand::PopClip
        ) {
            return None;
        }
        let bounds = command_bounds(command, viewport)?;
        rects.push(grow_region(bounds, TILE_DAMAGE_MARGIN_PX, viewport)?);
    }
    Some(disjoint_union(rects))
}

/// Tile-state repaint plan for the Desktop role. Backdrop refresh forces Full (a backdrop samples
/// beyond the tile). An exact union above `max_percent` of the viewport area forces Full, because
/// the strips would cost about as much as the whole frame.
#[allow(dead_code)]
pub(crate) fn plan_tile_damage(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    backdrop_refresh: bool,
    max_percent: u64,
) -> TileDamage {
    if backdrop_refresh {
        return TileDamage::Full;
    }
    if old == new {
        return TileDamage::Empty;
    }
    let Some(strips) = changed_tile_strips(old, new, viewport) else {
        return TileDamage::Full;
    };
    if strips.is_empty() {
        return TileDamage::Full;
    }
    // Cap overflow (including `disjoint_union` output grown past the cap by subtraction, and its
    // over-cap pass-through of overlapping rects) falls back to Full: never hand the painter
    // overlapping strips that would blend translucent pixels twice, and never drop the damage.
    if strips.len() > TILE_EXACT_MAX_STRIPS {
        return TileDamage::Full;
    }
    let viewport_area = u64::from(viewport.0) * u64::from(viewport.1);
    let area: u64 = strips.iter().map(|strip| strip.area()).sum();
    if area * 100 > viewport_area * max_percent {
        return TileDamage::Full;
    }
    TileDamage::Strips(strips)
}

/// `FLAMEWM_RENDER_TILE_DAMAGE`, read once. Only the exact value `1` opts in (see `tile_damage_enabled`).
pub(crate) fn tile_damage_env_override() -> Option<&'static str> {
    static VALUE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    VALUE
        .get_or_init(|| std::env::var("FLAMEWM_RENDER_TILE_DAMAGE").ok())
        .as_deref()
}

/// Wiring decision for the region strips, called only after `plan_region_paint` returned `Region`.
/// `None` keeps the caller's `stroke` strips unchanged. `Some` is the union of the exact changed-tile
/// strips and `stroke`, merged so no two rects overlap (translucent pixels must not blend twice).
///
/// The tile plan is used only when `enabled`, an old list exists, and both lists are region-supported
/// under `translucent`. That is the same support gate `plan_region_paint` already applied, so this never
/// widens it. `plan_tile_damage` returns `None`-equivalent (`Full`) above its share cap, and then the
/// caller keeps the bounding-box path. The strips it returns come from changed commands' bounds plus
/// `TILE_DAMAGE_MARGIN_PX`, so no changed pixel lies outside them.
#[cfg(test)]
pub(crate) fn tile_damage_strips(
    enabled: bool,
    old: Option<&[PaintCommand]>,
    new: &[PaintCommand],
    viewport: (u32, u32),
    translucent: bool,
    stroke: &[PixelRegion],
) -> Option<Vec<PixelRegion>> {
    let mut out = Vec::new();
    tile_damage_strips_into(enabled, old, new, viewport, translucent, stroke, &mut out)
        .then_some(out)
}

/// [`tile_damage_strips`] into a caller-owned buffer. Returns `true` with `out` holding the same
/// strips as `Some`; returns `false` (and leaves `out` empty) where the wrapper returns `None`.
pub(crate) fn tile_damage_strips_into(
    enabled: bool,
    old: Option<&[PaintCommand]>,
    new: &[PaintCommand],
    viewport: (u32, u32),
    translucent: bool,
    stroke: &[PixelRegion],
    out: &mut Vec<PixelRegion>,
) -> bool {
    out.clear();
    if !enabled {
        return false;
    }
    let Some(old) = old else {
        return false;
    };
    if !(region_supported_all(old, translucent) && region_supported_all(new, translucent)) {
        return false;
    }
    let TileDamage::Strips(tile) =
        plan_tile_damage(old, new, viewport, false, TILE_DAMAGE_MAX_PERCENT)
    else {
        return false;
    };
    let mut all = tile;
    all.extend_from_slice(stroke);
    let merged = disjoint_union(all);
    // Over the exact-strip cap the merge above is the overlapping pass-through, not a disjoint
    // union: report failure (leaving `out` empty) so the caller keeps its bounding-box path
    // instead of painting overlapping strips.
    if merged.len() > TILE_EXACT_MAX_STRIPS {
        return false;
    }
    out.extend(merged);
    true
}

/// Paint plan for exact strips from the tile path. Those strips already cover exactly the changed
/// pixels, so they are painted as they are: the cost model's `MergedRegion` would replace them with
/// one bounding box, which is the widening this path exists to remove. The §8.6 Full gate still
/// applies (exact area above half the viewport), and so does the fallback to [`plan_damage_paint`]
/// for a non-fresh base, a final frame or too many strips. Callers only use this after
/// `tile_damage_strips` returned `Some`.
#[allow(dead_code)]
pub(crate) fn plan_exact_strip_paint(
    region: PixelRegion,
    strips: Vec<PixelRegion>,
    viewport: (u32, u32),
    buffer: DamageBuffer,
    draw_cost: u64,
    cursor_only: bool,
    final_frame: bool,
) -> DamagePaintPlan {
    // `damage_buffer_from_base` yields only `Valid` (fresh) or `Invalid`, so `Valid` is the fresh test.
    let fresh = matches!(buffer, DamageBuffer::Valid { .. });
    if final_frame || !fresh || strips.is_empty() || strips.len() > TILE_EXACT_MAX_STRIPS {
        return plan_damage_paint(
            region,
            strips,
            viewport,
            buffer,
            draw_cost,
            cursor_only,
            final_frame,
        );
    }
    // Clip to the viewport before the area gate and the return: strips are painted as-is on
    // this path, so an out-of-window part must not reach the painter (and must not inflate
    // the exact-area gate). Fully outside strips cover no pixels; if none survive, delegate
    // so the committed frame falls back to the bounded region instead of dropping damage.
    let strips: Vec<PixelRegion> = strips
        .into_iter()
        .filter_map(|strip| bounded_region(strip, viewport))
        .collect();
    if strips.is_empty() {
        return plan_damage_paint(
            region,
            strips,
            viewport,
            buffer,
            draw_cost,
            cursor_only,
            final_frame,
        );
    }
    let output_area = u64::from(viewport.0) * u64::from(viewport.1);
    let exact_area: u64 = strips
        .iter()
        .map(|strip| strip.area())
        .fold(0, u64::saturating_add);
    if exact_area > output_area / 2 {
        return DamagePaintPlan::Full;
    }
    DamagePaintPlan::Regions(strips)
}
