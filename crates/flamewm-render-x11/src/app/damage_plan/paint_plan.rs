//! Strip selection and the damage paint plan: Full, Region strips, or no paint.

use super::*;

/// Test adapter for the historical strip choice; production calls [`plan_damage_paint`] with real
/// base freshness, command count and frame role. Several thin rings for one moved marquee each repeat the
/// clear, backdrop blit, command replay and copy; when they already cover most of their bounding
/// box, one box repaints few extra pixels and saves those repeated requests. Jay's damage renderer
/// (`.vendor/jay/src/damage.rs:135-167`, `DamageVisualizer::render`) subtracts covered pixels and
/// batches the rest into one draw; here the XRender clip is per rect, so the equivalent choice is
/// made by [`strips_for_paint_cost`] from measured rect count, area, overlap and buffer freshness.
/// Close moves keep their exact rings, far jumps collapse to one box.
#[cfg(test)]
pub(crate) fn strips_for_paint(region: PixelRegion, strips: Vec<PixelRegion>) -> Vec<PixelRegion> {
    // `plan_region_paint` already proved the base valid, so this wrapper can use a fresh buffer.
    // The strip bound is the effective output for this choice: comparing against the whole window
    // would make every small strip look free to merge. `draw_cost` is zero because callers have
    // already decided the command list is replayable and no command-count data reaches here.
    strips_for_paint_cost(region, strips, region.area(), DamageBuffer::fresh(), 0)
}

/// Cost-model version of [`strips_for_paint`]. `output_area` is the surface being clipped,
/// `buffer` is the base these strips would paint over, and `draw_cost` is the estimated command
/// replay cost for one paint pass. An unknown or invalid buffer deliberately collapses to the
/// caller's single bounded region: it is the conservative fallback, never a partial repaint over
/// a base whose contents are not known.
#[cfg(test)]
pub(crate) fn strips_for_paint_cost(
    region: PixelRegion,
    strips: Vec<PixelRegion>,
    output_area: u64,
    buffer: DamageBuffer,
    draw_cost: u64,
) -> Vec<PixelRegion> {
    if strips.is_empty() {
        return vec![region];
    }
    let rects: Vec<Rect> = strips
        .iter()
        .map(|strip| Rect {
            x: strip.x as f32,
            y: strip.y as f32,
            width: strip.width as f32,
            height: strip.height as f32,
        })
        .collect();
    let strategy = choose_damage_strategy(DamageCostInput {
        rects: &rects,
        output_area,
        buffer,
        estimated_draw_cost: draw_cost,
        cursor_only: false,
        final_frame: false,
    });
    match strategy {
        DamageStrategy::PreciseRegions | DamageStrategy::Batched => strips,
        // `NoRender` and `CursorOnly` describe a whole-frame plan; this adapter is already inside
        // a committed region frame, so returning no clip would silently drop the repaint. The
        // bounded region is the safe representative for every other strategy.
        DamageStrategy::NoRender
        | DamageStrategy::CursorOnly(_)
        | DamageStrategy::MergedRegion(_)
        | DamageStrategy::Full => vec![region],
    }
}

/// Outcome of the production cost-model decision. `Regions` are clips for the region painter;
/// `Full` hands the frame to the full painter. Every variant still paints the frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DamagePaintPlan {
    Regions(Vec<PixelRegion>),
    Full,
}

/// Real base freshness from the planning latch consumed by `redraw`. A completed Full, Skip or
/// Region paint leaves the backbuffer equal to the rebuilt commands, so it is a fresh base; an
/// unknown or failed base chooses `Full`.
pub(crate) fn damage_buffer_from_base(base_valid: bool) -> DamageBuffer {
    if base_valid {
        DamageBuffer::fresh()
    } else {
        DamageBuffer::Invalid
    }
}

/// Production entry for the §8.6 cost model. `region` is the planner's bounded damage, `strips`
/// are its optional edge rings, `draw_cost` is the real command count of the rebuilt scene,
/// `cursor_only` is the input-only redraw flag and `final_frame` forces a full paint. Unknown,
/// invalid or too-old bases choose `Full`; an empty damage set still returns the bounded region so
/// a committed frame is never dropped.
pub(crate) fn plan_damage_paint(
    region: PixelRegion,
    strips: Vec<PixelRegion>,
    viewport: (u32, u32),
    buffer: DamageBuffer,
    draw_cost: u64,
    cursor_only: bool,
    final_frame: bool,
) -> DamagePaintPlan {
    // Clip every strip to the viewport before any area math or strategy choice: a strip that
    // reaches past the window must paint only its inside part, and a fully outside strip covers
    // no pixels. If clipping empties the set, the empty-strips path below still returns the
    // bounded region, so a committed frame is never dropped by clipping.
    let strips: Vec<PixelRegion> = strips
        .into_iter()
        .filter_map(|strip| bounded_region(strip, viewport))
        .collect();
    // The fallback region is the bounded one, never the raw input: a zero-size or fully
    // outside region clips to nothing, so the only consistent empty representation is
    // `Full` (no 0-area/out-of-viewport rect reaches the painter), matching `pixel_region`.
    let Some(region) = bounded_region(region, viewport) else {
        return DamagePaintPlan::Full;
    };
    let rects: Vec<Rect> = if strips.is_empty() {
        vec![Rect {
            x: region.x as f32,
            y: region.y as f32,
            width: region.width as f32,
            height: region.height as f32,
        }]
    } else {
        strips
            .iter()
            .map(|strip| Rect {
                x: strip.x as f32,
                y: strip.y as f32,
                width: strip.width as f32,
                height: strip.height as f32,
            })
            .collect()
    };
    let output_area = u64::from(viewport.0) * u64::from(viewport.1);
    // Half-viewport gate on the exact changed area (the strip union when strips exist). The
    // bounding box is only the fallback when no exact strips were measured.
    let exact_area: u64 = if strips.is_empty() {
        region.area()
    } else {
        strips
            .iter()
            .map(|strip| strip.area())
            .fold(0, u64::saturating_add)
    };
    // `exact_area * 2 > output_area` rewritten: doubling saturates/wraps near u64::MAX.
    if exact_area > output_area / 2 {
        if plan_debug_enabled() {
            eprintln!(
                "FLAMEWM_PLAN full reason=region_too_large area={exact_area} viewport={output_area} \
                 rect={}x{}+{}+{} strips={}",
                region.width,
                region.height,
                region.x,
                region.y,
                strips.len()
            );
        }
        return DamagePaintPlan::Full;
    }
    let strategy = choose_damage_strategy(DamageCostInput {
        rects: &rects,
        output_area,
        buffer,
        estimated_draw_cost: draw_cost,
        cursor_only,
        final_frame,
    });
    let regions = match strategy {
        DamageStrategy::Full => return DamagePaintPlan::Full,
        // The caller already committed to painting this frame; NoRender is only meaningful at a
        // whole-frame decision point, so keep the bounded region rather than dropping damage.
        DamageStrategy::NoRender => vec![region],
        DamageStrategy::CursorOnly(rect) | DamageStrategy::MergedRegion(rect) => {
            pixel_region(rect, viewport).map_or_else(|| vec![region], |rect| vec![rect])
        }
        DamageStrategy::PreciseRegions | DamageStrategy::Batched => {
            if strips.is_empty() {
                vec![region]
            } else {
                strips
            }
        }
    };
    DamagePaintPlan::Regions(regions)
}
