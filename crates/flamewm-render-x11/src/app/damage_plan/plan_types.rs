//! Device-pixel regions, the redraw and Expose plan outcomes, and the per-redraw counters.

use super::*;

/// Device-pixel rectangle, always inside the window bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PixelRegion {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

impl PixelRegion {
    pub(crate) fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    pub(crate) fn intersects(self, other: PixelRegion) -> bool {
        // i64 ends: `other.x + other.width as i32` overflows/wraps for width > i32::MAX.
        let (x1, y1) = (
            i64::from(self.x) + i64::from(self.width),
            i64::from(self.y) + i64::from(self.height),
        );
        let (ox1, oy1) = (
            i64::from(other.x) + i64::from(other.width),
            i64::from(other.y) + i64::from(other.height),
        );
        i64::from(self.x) < ox1
            && i64::from(other.x) < x1
            && i64::from(self.y) < oy1
            && i64::from(other.y) < y1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RedrawPlan {
    Full,
    Region(PixelRegion),
    /// The rebuilt command list is identical to the one already in the backbuffer: there is nothing
    /// to draw and nothing to present.
    Skip,
}

/// Outcome of the latched Expose rectangles for one redraw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExposePlan {
    /// Nothing latched: the normal damage plan decides.
    Absent,
    /// Paint exactly these device rects over the restored backdrop.
    Regions(Vec<PixelRegion>),
    /// No exact rect repaint is provable: take the Full path.
    Full,
}

#[cfg(test)]
/// Everything besides the damage that must be unchanged for a region repaint to be
/// equivalent to a full one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlanInput {
    pub(crate) damage: SurfaceDamage,
    pub(crate) viewport: (u32, u32),
    /// Viewport, scale, interaction and scroll fingerprint match the retained scene.
    pub(crate) fingerprint_unchanged: bool,
    /// A node or surface backdrop samples the scene beneath it and must be refreshed.
    pub(crate) backdrop_refresh_needed: bool,
    /// A Full repaint was latched and not yet consumed.
    pub(crate) full_latched: bool,
    /// The retained backbuffer still holds the last presented scene.
    pub(crate) backbuffer_valid: bool,
}

#[cfg(test)]
/// Chooses the repaint for one redraw. Anything not provably local is `Full`.
pub(crate) fn plan_redraw(input: PlanInput) -> RedrawPlan {
    let SurfaceDamage::Region(rect) = input.damage else {
        return RedrawPlan::Full;
    };
    let stale = !input.fingerprint_unchanged
        || input.backdrop_refresh_needed
        || input.full_latched
        || !input.backbuffer_valid;
    if stale {
        return RedrawPlan::Full;
    }
    match pixel_region(rect, input.viewport) {
        Some(region) => RedrawPlan::Region(region),
        None => RedrawPlan::Full,
    }
}

/// Rounds a logical damage rect outward to device pixels and clips it to the viewport.
/// Returns `None` when the result is empty, so the caller falls back to `Full`.
pub(crate) fn pixel_region(rect: Rect, viewport: (u32, u32)) -> Option<PixelRegion> {
    let (vw, vh) = (viewport.0 as f32, viewport.1 as f32);
    let x0 = rect.x.floor().max(0.0).min(vw);
    let y0 = rect.y.floor().max(0.0).min(vh);
    let x1 = (rect.x + rect.width).ceil().max(0.0).min(vw);
    let y1 = (rect.y + rect.height).ceil().max(0.0).min(vh);
    (x1 > x0 && y1 > y0).then_some(PixelRegion {
        x: x0 as i32,
        y: y0 as i32,
        width: (x1 - x0) as u32,
        height: (y1 - y0) as u32,
    })
}

/// Exact device rects for latched exact damage (Expose events and forwarded Region damage),
/// clipped to the viewport. `SurfaceDamage::merge` already unions overlapping or touching rects,
/// so the result is disjoint and the painter's overlap guard is never triggered by exact input.
pub(crate) fn expose_regions(damage: SurfaceDamage, viewport: (u32, u32)) -> Vec<PixelRegion> {
    match damage {
        SurfaceDamage::None => Vec::new(),
        SurfaceDamage::Region(rect) => pixel_region(rect, viewport).into_iter().collect(),
        SurfaceDamage::Regions(regions) => regions
            .as_slice()
            .iter()
            .filter_map(|rect| pixel_region(*rect, viewport))
            .collect(),
        // Callers only forward exact damage; a Full latch has no exact rects to paint.
        SurfaceDamage::Full => Vec::new(),
    }
}

/// Smallest region covering every rect, for the `RedrawPlan::Region` bounds of an Expose paint.
pub(crate) fn bounding_region(regions: &[PixelRegion]) -> Option<PixelRegion> {
    regions
        .iter()
        .copied()
        .reduce(|union, region| merge_region(Some(union), region))
}

/// Chooses the exact-damage repaint (Expose or forwarded Region damage). `scene_identical` is true
/// only when the rebuilt command list is known equal to the backbuffer (a retained-paint cache
/// hit) and no backdrop or clip state changed since, the proof `cache_skip` takes; `base_valid` is
/// the planning base latch. Anything not provably exact is `Full`: an exact rect is repainted by
/// replaying every content command over the restored backdrop, which equals a Full paint of that
/// rect only when the rest of the frame is current.
///
/// The document-driven incremental path stays opt-in (`region_enabled` in [`plan_region_paint`])
/// because an incremental frame regressed terminal updates. Exact damage whose scene is provably
/// identical is a different case: the rects name pixels that changed on screen while the retained
/// scene did not, so the caller's `scene_identical` is the only gate and this planner does not
/// consult that opt-in.
pub(crate) fn plan_expose_paint(
    damage: SurfaceDamage,
    viewport: (u32, u32),
    base_valid: bool,
    full_latched: bool,
    scene_identical: bool,
) -> ExposePlan {
    if damage.is_empty() {
        return ExposePlan::Absent;
    }
    if matches!(damage, SurfaceDamage::Full) || !base_valid || full_latched || !scene_identical {
        return ExposePlan::Full;
    }
    let regions = expose_regions(damage, viewport);
    if regions.is_empty() {
        // Clipped away entirely: nothing visible to repaint.
        return ExposePlan::Absent;
    }
    ExposePlan::Regions(regions)
}

/// Per-redraw counters: the cost model for the Full and Region paths.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RedrawCounters {
    pub(crate) frames: u64,
    /// Pixels the clear, backdrop and paint passes were allowed to touch.
    pub(crate) clip_area_px: u64,
    /// Pixels copied from the backbuffer to the window.
    pub(crate) copy_area_px: u64,
    /// Paint commands visited, whether or not they drew.
    pub(crate) paint_command_visits: u64,
    /// Shape-mask refresh calls that reached the XShape bridge.
    pub(crate) shape_calls: u64,
    /// Frames planned or painted as a full repaint.
    pub(crate) full_frames: u64,
    /// Frames painted as a region.
    pub(crate) region_frames: u64,
    /// Planner decisions that chose Full only because the planning base was invalid.
    pub(crate) base_invalid_plans: u64,
}

impl RedrawCounters {
    /// Counts a planner input that was forced Full by the invalid base.
    pub(crate) fn note_plan_input(&mut self, input: &RegionInput<'_>) {
        if base_invalid_decides(input) {
            self.base_invalid_plans += 1;
        }
    }

    /// Records one redraw. `visits` is the command count; `shape` marks a shape call.
    pub(crate) fn record(
        &mut self,
        plan: RedrawPlan,
        viewport: (u32, u32),
        visits: u64,
        shape: bool,
    ) {
        let full = u64::from(viewport.0) * u64::from(viewport.1);
        let area = match plan {
            RedrawPlan::Full => full,
            RedrawPlan::Region(region) => region.area(),
            RedrawPlan::Skip => 0,
        };
        match plan {
            RedrawPlan::Full => self.full_frames += 1,
            RedrawPlan::Region(_) => self.region_frames += 1,
            RedrawPlan::Skip => {}
        }
        self.frames += 1;
        self.clip_area_px += area;
        self.copy_area_px += area;
        self.paint_command_visits += visits;
        self.shape_calls += u64::from(shape);
    }
}
