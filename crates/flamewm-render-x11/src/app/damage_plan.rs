//! Redraw planning for the X11 scene: a pure decision between a full repaint, a
//! region-clipped repaint, and skipping an unchanged scene, plus the counters that measure
//! either path.
//!
//! The live path is `Full`, plus `Skip` when an input-only redraw rebuilds an identical command
//! list. The incremental region path is **opt-in** (`FLAMEWM_RENDER_REGION=1`) and off by default:
//! Xft has no XRender clip, so region text is cropped by hand, and a stale region leaves partial
//! windows and leftover overlays. Turning it on by default regressed terminal updates.

use flamewm_render_core::SurfaceDamage;
use flamewm_render_core::lower::{intersect, node_backdrop_clip, scale_rect, stack_bounds};
use flamewm_render_core::{
    Color, DamageBuffer, DamageCostInput, DamageStrategy, PaintCommand, Rect,
    choose_damage_strategy, coalesce_bands,
};

use crate::native::rounded::clamp_radius;
use crate::xrender_aa::{fill_row_runs_into, stroke_row_runs_into};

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

/// Device bounds that a supported opaque command can touch, including its anti-aliased
/// edge. `None` means the command is outside the region-paint subset.
fn supported_bounds(command: &PaintCommand) -> Option<(Rect, f32)> {
    match command {
        PaintCommand::FillRect { rect, radius, .. } => Some((*rect, *radius)),
        PaintCommand::StrokeRect {
            rect,
            width,
            radius,
            ..
        } => Some((*rect, width.max(*radius))),
        // The thumb is a 3 px-radius rounded strip drawn *inside* `rect` (the track box), so the
        // track box is a conservative bound. It is translucent, which `region_supported` already
        // requires, and `paint_region` guarantees the XRender path that clips it to the region.
        PaintCommand::ScrollbarThumb { rect, .. } => Some((*rect, 3.0)),
        _ => None,
    }
}

/// Whether a rect fill or stroke is solid. Translucent ones blend over the scene beneath them,
/// so they are only region-safe while that scene is the same one the backbuffer was painted on.
fn opaque_fill(command: &PaintCommand) -> bool {
    matches!(
        command,
        PaintCommand::FillRect { color, .. } | PaintCommand::StrokeRect { color, .. } if color.a == 255
    )
}

/// Guard, in device pixels, around a rect scaled by a non-unit factor. Each scaled edge is rounded
/// once (`snap_device_rect`, fill rounding), so it can move by at most half a pixel; one pixel covers it.
pub(crate) const DEVICE_RECT_GUARD_PX: f32 = 1.0;

/// Guard for a rect drawn at `scale`: none at unit scale, where the logical reach already covers rounding.
fn device_guard(scale: f32) -> f32 {
    if scale == 1.0 {
        0.0
    } else {
        DEVICE_RECT_GUARD_PX
    }
}

/// Device pixels for a logical rect drawn at `scale`: the rect is scaled, rounded outward (floor min,
/// ceil max), grown by [`DEVICE_RECT_GUARD_PX`] at non-unit scale, and clipped to the viewport.
/// `None` for an unusable scale or an empty result.
pub(crate) fn device_pixel_region(
    rect: Rect,
    scale: f32,
    viewport: (u32, u32),
) -> Option<PixelRegion> {
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    let guard = device_guard(scale);
    let device = scale_rect(rect, scale);
    pixel_region(
        Rect {
            x: device.x - guard,
            y: device.y - guard,
            width: device.width + 2.0 * guard,
            height: device.height + 2.0 * guard,
        },
        viewport,
    )
}

/// The device rect of a logical rect at `scale`, grown by `reach` device pixels plus the two-pixel
/// anti-aliasing margin. At unit scale this is exactly the logical grow used before scaling existed.
fn device_grown(rect: Rect, scale: f32, reach: f32) -> Rect {
    let device = scale_rect(rect, scale);
    let pad = reach.ceil() + 2.0;
    Rect {
        x: device.x - pad,
        y: device.y - pad,
        width: device.width + 2.0 * pad,
        height: device.height + 2.0 * pad,
    }
}

/// Device pixels above a text run's baseline-minus-`size` top edge that its ink may still reach.
/// The rasterizer's em is `round(size).clamp(6, 96)`; ink up to 1.25 em plus one pixel of rounding is
/// covered (stacked accents, CJK and fallback faces with ascenders above 1.0 em). Widening a bound only
/// repaints more, so this is pixel-safe.
fn text_top_pad(size: f32) -> f32 {
    let em = size.clamp(6.0, 96.0).round();
    (0.25 * em).ceil() + 1.0
}

/// Conservative device pixels a supported command may write when drawn at `scale`. Each arm mirrors
/// the device geometry `paint` uses: origins and sizes scaled, radii and widths in device pixels,
/// image boxes scaled before the one-pixel pad, and the text shadow blur clamped in device space.
/// `None` means the command is outside the region-paint subset, or the scale is unusable.
pub(crate) fn command_bounds_at(
    command: &PaintCommand,
    viewport: (u32, u32),
    scale: f32,
) -> Option<PixelRegion> {
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    if let PaintCommand::PushClip { rect } = command {
        return device_pixel_region(*rect, scale, viewport);
    }
    if let PaintCommand::Text { x, y, size, .. } = command {
        // `paint` scales the origin and size. Glyph ink lies between the ascent and the descent; a run
        // may extend to the window's right edge. The top edge also grows by `text_top_pad`, since ink
        // can rise above one em.
        let (x, y, size) = (x * scale, y * scale, size * scale);
        let top = text_top_pad(size);
        let rect = Rect {
            x: x - size,
            y: y - size - top,
            width: viewport.0 as f32 + size,
            height: 3.0 * size + top,
        };
        return pixel_region(rect, viewport);
    }
    if let PaintCommand::Image { rect, .. } = command {
        // `paint` blits the snapped device box. The scaled edges round by at most half a pixel each,
        // so one device pixel of padding covers them (at unit scale: the logical box grown by one).
        let device = scale_rect(*rect, scale);
        return pixel_region(
            Rect {
                x: device.x - 1.0,
                y: device.y - 1.0,
                width: device.width + 2.0,
                height: device.height + 2.0,
            },
            viewport,
        );
    }
    if let PaintCommand::TextShadow {
        x,
        y,
        size,
        blur_radius,
        ..
    } = command
    {
        // Mirrors `paint_text_shadow`, which takes the device origin, size and blur (radius clamped to
        // 8 in device pixels). The coverage mask extends `pad` beyond the glyph box on every side,
        // plus a few pixels of slack for the glyph origin rounding.
        let (x, y, size) = (x * scale, y * scale, size * scale);
        let radius = (blur_radius * scale).clamp(0.0, 8.0);
        let pad = (radius * 3.0).ceil() + 8.0;
        // The shadow's glyphs rise above one em like plain text: grow the top only where its pad is short.
        let top_extra = (text_top_pad(size) - pad).max(0.0);
        let rect = Rect {
            x: x - size - pad,
            y: y - size - pad - top_extra,
            width: viewport.0 as f32 + size + 2.0 * pad,
            height: 4.0 * size + 2.0 * pad + top_extra,
        };
        return pixel_region(rect, viewport);
    }
    if let PaintCommand::NodeBackdrop { rect, .. } = command {
        // `paint_node_backdrop` writes only its clipped capture rect: the blur is masked to the node's
        // shape and composited over that rect and nothing else.
        let device = super::surface_backdrop::node_device_rect(*rect, scale);
        let (x, y, width, height) = node_backdrop_clip(device, viewport)?;
        return Some(PixelRegion {
            x,
            y,
            width,
            height,
        });
    }
    // Reach is in device pixels: the radius and the stroke width are both scaled by `paint`. A stroke is
    // drawn inside its rect, so `max(width, radius)` in device space bounds its ring and AA edge.
    let (rect, reach) = match command {
        PaintCommand::FillRect { rect, radius, .. } => (*rect, radius * scale),
        PaintCommand::StrokeRect {
            rect,
            width,
            radius,
            ..
        } => (*rect, (width * scale).max(radius * scale)),
        // The thumb is drawn at 3 device pixels of radius (`paint`: `3.0 * scale`) inside this box.
        PaintCommand::ScrollbarThumb { rect, .. } => (*rect, 3.0 * scale),
        _ => return None,
    };
    pixel_region(device_grown(rect, scale, reach), viewport)
}

/// [`command_bounds_at`] for an unscaled frame (scale 1.0), where device and logical pixels agree.
#[allow(dead_code)]
pub(crate) fn command_bounds(command: &PaintCommand, viewport: (u32, u32)) -> Option<PixelRegion> {
    command_bounds_at(command, viewport, 1.0)
}

/// Opaque text: a run in a solid colour. Translucent runs need a stable backdrop, like fills.
fn opaque_text(command: &PaintCommand) -> bool {
    matches!(command, PaintCommand::Text { color, .. } if color.a == 255)
}

/// Images and text shadows blend over what is beneath them. The planner does not read the
/// decoded pixels, so both need the same stable-backdrop proof as translucent fills.
fn backdrop_blended(command: &PaintCommand) -> bool {
    matches!(
        command,
        PaintCommand::Image { .. } | PaintCommand::TextShadow { .. }
    )
}

/// Commands with no pixels of their own: clip pushes and pops, and `ScrollbarTrack`, for which this
/// renderer draws nothing (the trough and thumb are ordinary fills). They are always replayed so the
/// clip stack and ordering match the Full path, and they bound no pixels.
pub(crate) fn no_pixel_command(command: &PaintCommand) -> bool {
    matches!(
        command,
        PaintCommand::PushClip { .. } | PaintCommand::PopClip | PaintCommand::ScrollbarTrack { .. }
    )
}

/// `translucent` admits translucent rect fills and strokes; the caller proves the backdrop under
/// them is the one the backbuffer was painted over.
fn region_supported(command: &PaintCommand, translucent: bool) -> bool {
    (supported_bounds(command).is_some() && (translucent || opaque_fill(command)))
        || (matches!(command, PaintCommand::Text { .. }) && (translucent || opaque_text(command)))
        || (backdrop_blended(command) && translucent)
        // A node backdrop is a blur of the scene beneath it, so it needs the same stable base as a
        // translucent fill. Its replay is gated by `node_backdrops_replayable` in `plan_region_paint`.
        || (matches!(command, PaintCommand::NodeBackdrop { .. }) && translucent)
        || no_pixel_command(command)
}

/// Whether every `NodeBackdrop` in `new` may replay its cached blur (`paint_node_backdrop_cached`)
/// instead of sampling the backbuffer.
///
/// A blur reads only the pixels inside its clipped capture rect (its node rect clipped to the scene),
/// and the cache entry is exact when those pixels equal the ones the blur was computed from. So a
/// node backdrop stays replayable while no earlier pixel it samples has changed. Walking the lists in
/// paint order, `affected` is the device bounds that may now paint differently: every changed command
/// (old and new bounds) and every unchanged command that paints over `affected`. A glass whose clip
/// misses `affected` samples unchanged pixels, so its cached blur is exact even when commands after
/// it changed. A glass whose clip hits `affected`, or a changed glass, is refused.
///
/// The base (surface and window backdrop) is already proven unchanged by the caller. Images carry their
/// asset `revision`, so a changed asset is a changed command; the proof is still limited to
/// interaction-only redraws, the same condition `Skip` relies on.
///
/// The cache entry was blurred by the last Full frame that painted this node, not by `old`. Each
/// region step keeps the sampled pixels equal to that Full frame's, by the same argument per step:
/// pixels outside `affected` are equal between `old` and `new` after every command before the glass.
/// A list without glass returns early, but then the next frame cannot contain the glass at the same
/// index, so it is refused. The GPU whole-frame painter and the tile plan refuse every glass here
/// through `scaled_paint_path_active`, so their skipped `finish_node_backdrops` never feeds a replay.
fn node_backdrops_replayable(
    old: &[PaintCommand],
    new: &[PaintCommand],
    interaction_only: bool,
    viewport: (u32, u32),
    scale: f32,
) -> bool {
    if !new
        .iter()
        .any(|command| matches!(command, PaintCommand::NodeBackdrop { .. }))
    {
        return true;
    }
    interaction_only && node_backdrops_proven(old, new, viewport, scale)
}

/// The command walk behind [`node_backdrops_replayable`], without its interaction-only gate. A full
/// paint uses it when the caller proved the base (viewport, window and surface backdrops, validity)
/// unchanged and the cache entry was blurred from `old`'s scene, so `paint_node_backdrop` may skip
/// the backbuffer capture.
pub(crate) fn node_backdrops_proven(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> bool {
    if scaled_paint_path_active() {
        return false;
    }
    let mut affected: Option<PixelRegion> = None;
    for index in 0..old.len().max(new.len()) {
        let (before, after) = (old.get(index), new.get(index));
        if before != after {
            for command in [before, after].into_iter().flatten() {
                if no_pixel_command(command) {
                    return false;
                }
                let Some(bounds) = command_bounds_at(command, viewport, scale) else {
                    return false;
                };
                affected = Some(merge_region(affected, bounds));
            }
            // A changed glass has a new blur geometry or opacity: its cached entry cannot be replayed.
            if matches!(after, Some(PaintCommand::NodeBackdrop { .. })) {
                return false;
            }
            continue;
        }
        let Some(command) = after else { continue };
        let Some(region) = affected else { continue };
        if no_pixel_command(command) {
            continue;
        }
        let Some(bounds) = command_bounds_at(command, viewport, scale) else {
            return false;
        };
        if !bounds.intersects(region) {
            continue;
        }
        // A glass that samples pixels changed by an earlier command samples a different scene.
        if matches!(command, PaintCommand::NodeBackdrop { .. }) {
            return false;
        }
        // An unchanged command over changed pixels writes pixels that may differ too.
        affected = Some(merge_region(Some(region), bounds));
    }
    true
}

/// Whether every command in `commands` is region-safe (see [`region_eligible`]).
pub(crate) fn region_supported_all(commands: &[PaintCommand], translucent: bool) -> bool {
    commands
        .iter()
        .all(|command| region_supported(command, translucent))
}

/// True when every command is an unscaled rect fill or stroke, a text run, an image, a text shadow,
/// or a clip push or pop. A node backdrop is admitted only for translucent frames and only when
/// `node_backdrops_replayable` holds in `plan_region_paint`. Translucent fills, translucent
/// text, images and text shadows need `translucent` (a stable backdrop).
///
/// A scale other than 1.0 is admitted only by [`region_scale_allowed`], which is opt-in via
/// `FLAMEWM_RENDER_REGION_SCALED=1`. The command bounds are device-space at every scale (see
/// [`command_bounds_at`]), and the planner refuses scaled regions on the GPU and tile paths
/// ([`scaled_paint_path_active`]).
pub(crate) fn region_eligible(commands: &[PaintCommand], scale: f32, translucent: bool) -> bool {
    region_scale_allowed(scale)
        && !commands.is_empty()
        && region_supported_all(commands, translucent)
}

/// Unit scale is always admitted. Any other finite positive scale is admitted only when
/// `FLAMEWM_RENDER_REGION_SCALED=1`; with the variable unset the planner stays `Full` at that scale.
pub(crate) fn region_scale_allowed(scale: f32) -> bool {
    scale == 1.0 || (scale.is_finite() && scale > 0.0 && region_scaled_enabled())
}

/// Whether one region may be replayed at `scale` without the opt-in.
///
/// At unit scale every supported command is device-exact. At another scale the global opt-in
/// admits anything, but without it a region is still exact when no Xft text or text shadow
/// intersects it: glyph ink is the one bound the planner only estimates, and a hard clip edge
/// across a glyph is the historical scaled-region regression. Rect fills, strokes, images and
/// cached node backdrops are bounded in device space with their anti-aliasing pad
/// ([`command_bounds_at`]), so they replay exactly inside the region clip.
pub(crate) fn region_scale_exact(
    commands: &[PaintCommand],
    region: PixelRegion,
    viewport: (u32, u32),
    scale: f32,
) -> bool {
    if region_scale_allowed(scale) {
        return true;
    }
    if !(scale.is_finite() && scale > 0.0) {
        return false;
    }
    commands.iter().all(|command| match command {
        PaintCommand::Text { .. } | PaintCommand::TextShadow { .. } => {
            command_bounds_at(command, viewport, scale)
                .is_some_and(|bounds| !bounds.intersects(region))
        }
        _ => true,
    })
}

/// Kill-switch parse for `FLAMEWM_RENDER_REGION_SCALED`: only the exact value `1` opts in.
pub(crate) fn region_scaled_from_env(value: Option<&str>) -> bool {
    value == Some("1")
}

/// `FLAMEWM_RENDER_REGION_SCALED`, read once at startup; default off.
pub(crate) fn region_scaled_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        region_scaled_from_env(
            std::env::var("FLAMEWM_RENDER_REGION_SCALED")
                .ok()
                .as_deref(),
        )
    })
}

/// True when a frame at a non-unit scale would be painted by a path the region planner does not bound
/// at that scale: the GPU whole-frame painter (`paint_full_gpu`, reached whenever the acceleration
/// mode is GPU) or the desktop tile plan (its strips are bounded at scale 1).
pub(crate) fn scaled_paint_path_active() -> bool {
    crate::accel::render_acceleration() == crate::accel::RenderAcceleration::Gpu
        || tile_damage_env_override().is_some()
}

/// Inputs to the region-paint decision for one redraw.
#[derive(Clone, Copy)]
pub(crate) struct RegionInput<'a> {
    /// Commands last painted into the backbuffer; `None` before the first paint.
    pub(crate) old: Option<&'a [PaintCommand]>,
    pub(crate) new: &'a [PaintCommand],
    pub(crate) scale: f32,
    pub(crate) viewport: (u32, u32),
    /// `FLAMEWM_RENDER_REGION=1` (or a test override).
    pub(crate) enabled: bool,
    /// Viewport and scale equal the last painted layout key.
    pub(crate) viewport_unchanged: bool,
    /// A surface or window backdrop that changed since the backbuffer was painted, or an active
    /// clip stack, samples beyond the region.
    pub(crate) backdrops: bool,
    /// No surface backdrop, or the installed one is the pixmap the backbuffer was painted over.
    /// A changed surface backdrop samples beyond the region, so it forces Full like `backdrops`.
    pub(crate) surface_backdrop_unchanged: bool,
    /// The window backdrop is unchanged since the backbuffer was painted, so translucent fills
    /// may take the region path over it.
    pub(crate) translucent: bool,
    /// Input alone asked for this redraw: no document damage, no revision change. Only then may an
    /// unchanged command list be skipped instead of repainted.
    pub(crate) interaction_only: bool,
    /// A Full repaint was latched for this redraw.
    pub(crate) full_latched: bool,
    /// The backbuffer equals the last rebuilt command list (planning base, see
    /// `planning_base_after_paint`). Region frames keep it true; the Expose latch is separate.
    pub(crate) base_valid: bool,
    /// The retained paint cache still describes this frame: document mark unchanged, interaction
    /// equal, scroll fingerprint equal and the layout reused. Then an identical command list proves
    /// identical pixels even for a document-driven frame, because no retained asset can have changed
    /// under it.
    pub(crate) cache_valid: bool,
}

/// Region when every gate holds and the command diff is local; `Full` otherwise.
pub(crate) fn plan_region_paint(input: RegionInput<'_>) -> RedrawPlan {
    // Attribution for the one question the counters cannot answer: why a frame that only touched two
    // rows still repainted the whole window. Off unless `FLAMEWM_DEBUG_PLAN` is set, and free when
    // it is off (the flag is read once).
    let full = |why: &str| {
        if plan_debug_enabled() {
            eprintln!("FLAMEWM_PLAN full reason={why}");
        }
        RedrawPlan::Full
    };
    if !input.viewport_unchanged {
        return full("viewport_changed");
    }
    if input.backdrops {
        return full("backdrop_or_clip");
    }
    if !input.surface_backdrop_unchanged {
        return full("surface_backdrop_changed");
    }
    if input.full_latched {
        return full("full_latched");
    }
    if !input.base_valid {
        return full("base_invalid");
    }
    let Some(old) = input.old else {
        return full("no_previous_commands");
    };
    // The rebuilt scene is identical to the one already in the backbuffer, so painting it would
    // reproduce the same pixels. Skipping is only safe with proof that the pixels are current:
    // interaction was the sole reason for the redraw, or the retained paint cache still matches
    // this frame (`cache_valid`). Otherwise an identical command list can hide a changed retained
    // asset, so a document-driven frame repaints in full.
    // One walk decides both questions: identical lists (skip candidate) and, when they differ, the
    // changed bounds. Equal-length lists used to be compared by `==` and then walked again by the
    // diff; `diff_commands_at` does both in a single pass.
    let region = match diff_commands_at(old, input.new, input.viewport, input.scale) {
        CommandDiff::Identical => {
            // Interaction-only frames are safe to skip, and so is a cache-valid frame: the retained
            // paint cache proves the mark, interaction, scroll and layout all match, so no retained
            // asset can have changed the pixels behind equal command fields. Without that proof an
            // identical list may still be stale and the document-driven frame repaints in full.
            if input.interaction_only || input.cache_valid {
                if plan_debug_enabled() {
                    eprintln!("FLAMEWM_PLAN skip reason=identical_commands");
                }
                return RedrawPlan::Skip;
            }
            return full("no_local_diff");
        }
        CommandDiff::Changed(Some(region)) => region,
        // `None` means no command changed bounds or an unsupported command appeared.
        // Only equal lists may skip.
        CommandDiff::Changed(None) => return full("no_local_diff"),
    };
    // Region painting is opt-in; the live default is a Full repaint of a real diff.
    if !input.enabled {
        return full("region_disabled");
    }
    if !region_eligible(input.new, input.scale, input.translucent) {
        // At a non-unit scale without the global opt-in, keep the glyph gate but still admit a
        // region that cannot cut text: a hover fill away from any text is device-exact.
        let scaled_exact = !input.new.is_empty()
            && region_supported_all(input.new, input.translucent)
            && region_scale_exact(input.new, region, input.viewport, input.scale);
        if !scaled_exact {
            if plan_debug_enabled() {
                let bad = input
                    .new
                    .iter()
                    .find(|command| !region_supported(command, input.translucent));
                eprintln!(
                    "FLAMEWM_PLAN full reason=new_commands_ineligible scale={} translucent={} \
                     commands={} first_unsupported={bad:?}",
                    input.scale,
                    input.translucent,
                    input.new.len()
                );
            }
            return RedrawPlan::Full;
        }
    }
    // A scaled frame that would run on the GPU whole-frame painter or the tile plan is never a region.
    if input.scale != 1.0 && scaled_paint_path_active() {
        return full("scaled_paint_path");
    }
    if !node_backdrops_replayable(
        old,
        input.new,
        input.interaction_only,
        input.viewport,
        input.scale,
    ) {
        return full("node_backdrop_unreplayable");
    }
    if !region_supported_all(old, input.translucent) {
        return full("old_commands_ineligible");
    }
    // The bounding box is not the damage: old+new overlay extents of a moving marquee can cover most
    // of the viewport while the exact changed strips stay thin. The size gate therefore runs on the
    // exact strip union in `plan_damage_paint`, which has the strips; this stage only names the box.
    let viewport_area = u64::from(input.viewport.0) * u64::from(input.viewport.1);
    // Kill switch (`FLAMEWM_REGION_BASE_LATCH=0`): restore the old bounding-box Full promotion.
    if !region_base_latch_enabled() && region.area() * 2 > viewport_area {
        return full("region_too_large");
    }
    if plan_debug_enabled() {
        eprintln!(
            "FLAMEWM_PLAN region area={} viewport={viewport_area} rect={}x{}+{}+{}",
            region.area(),
            region.width,
            region.height,
            region.x,
            region.y
        );
    }
    RedrawPlan::Region(region)
}

/// Planning base after a completed redraw. Every finished outcome leaves the backbuffer equal to the
/// rebuilt command list: Full repaints it, Skip proves it already matches, and a Region paint writes
/// exactly the strips that differ (a failed region paint falls back to Full before this point). So a
/// Region frame keeps the base for the next diff. The Expose latch is separate and stays false after
/// Region; a failed redraw returns early and never reaches this write.
pub(crate) fn planning_base_after_paint(used: RedrawPlan) -> bool {
    planning_base_after_paint_with(used, region_base_latch_enabled())
}

/// Pure form of [`planning_base_after_paint`]. With the latch off (`FLAMEWM_REGION_BASE_LATCH=0`) a
/// Region paint invalidates the base again, which is the pre-latch behaviour.
pub(crate) fn planning_base_after_paint_with(used: RedrawPlan, latch: bool) -> bool {
    match used {
        RedrawPlan::Full | RedrawPlan::Skip => true,
        RedrawPlan::Region(_) => latch,
    }
}

/// Kill switch parse: only the exact value `0` disables the base latch and the bounding-box gate.
pub(crate) fn region_base_latch_from_env(value: Option<&str>) -> bool {
    value != Some("0")
}

/// `FLAMEWM_REGION_BASE_LATCH`, read once at startup; default on.
pub(crate) fn region_base_latch_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        region_base_latch_from_env(std::env::var("FLAMEWM_REGION_BASE_LATCH").ok().as_deref())
    })
}

/// True when the planner's first Full reason is the invalid base: the same gate order as
/// [`plan_region_paint`] (viewport, backdrops, latch, then base), so the count is exact.
pub(crate) fn base_invalid_decides(input: &RegionInput<'_>) -> bool {
    input.viewport_unchanged
        && !input.backdrops
        && !input.full_latched
        && !input.base_valid
        && input.old.is_some()
}

/// Gesture end for the desktop rubber band: the pressed node was released. Pure so the scrub
/// trigger is testable; `redraw` forces exactly one Full on the frame where this holds.
pub(crate) fn pointer_gesture_ended(
    desktop: bool,
    previous_active: Option<u32>,
    active: Option<u32>,
) -> bool {
    desktop && previous_active.is_some() && active.is_none()
}

/// Prints the counters when `FLAMEWM_DEBUG_PLAN` is set, for before/after comparison.
pub(crate) fn log_redraw_counters(counters: &RedrawCounters) {
    if plan_debug_enabled() {
        eprintln!(
            "FLAMEWM_PLAN counters frames={} full={} region={} base_invalid={} clip_px={} copy_px={} visits={}",
            counters.frames,
            counters.full_frames,
            counters.region_frames,
            counters.base_invalid_plans,
            counters.clip_area_px,
            counters.copy_area_px,
            counters.paint_command_visits
        );
    }
}

fn plan_debug_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("FLAMEWM_DEBUG_PLAN").is_some())
}

/// Whether one surface may use the incremental region path.
///
/// `FLAMEWM_RENDER_REGION` still wins in both directions. Unset, the path stays off for ordinary
/// windows — an incremental frame regressed terminal updates, which is what the opt-in protects —
/// and is on for the desktop, whose entire content is a full-screen wallpaper image: there a
/// selection marquee moving across empty desktop repainted every wallpaper pixel per input burst.
/// The desktop scene is otherwise static and its rect-only diffs are exactly what the planner
/// supports; every unsupported command or gate still falls back to `Full` inside
/// [`plan_region_paint`], so this changes the cost, not the pixels.
pub(crate) fn region_paint_enabled(desktop_role: bool, override_value: Option<&str>) -> bool {
    match override_value {
        Some("0") => false,
        Some(_) => true,
        None => desktop_role,
    }
}

/// Roles whose default is the region path. The desktop repaints a marquee locally, menus repaint one
/// hovered row, and the dock repaints only its two hover-scaled icon rects (its icons are absolute,
/// isolated nodes, so a hover write is a geometry change with no relayout). The dock surface is ARGB:
/// its region clear is the same transparent pixel as the Full clear (`surface_clear_pixel`), and any
/// backdrop, translucency, viewport, first-frame or non-local case still falls back to Full in
/// `plan_region_paint`.
pub(crate) fn region_paint_role_default(role: crate::config::X11WindowRole) -> bool {
    use crate::config::X11WindowRole;
    matches!(
        role,
        X11WindowRole::Desktop
            | X11WindowRole::PopupMenu
            | X11WindowRole::DropdownMenu
            | X11WindowRole::Dock
    )
}

/// Whether translucent fills and images may take the region path. A window backdrop snapshot that
/// is absent or unchanged, and a surface backdrop that is absent or unchanged, means nothing
/// outside the region is sampled differently from the backbuffer's last paint. Region paints
/// restore the backdrop per region before replaying commands (`RegionOp::RestoreBackdrop`), so the
/// blend under each region equals the full paint's.
pub(crate) fn region_translucent(
    window_backdrop_present: bool,
    window_backdrop_unchanged: bool,
    surface_backdrop_present: bool,
    surface_backdrop_unchanged: bool,
) -> bool {
    (!window_backdrop_present || window_backdrop_unchanged)
        && (!surface_backdrop_present || surface_backdrop_unchanged)
}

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

fn bounded_region(region: PixelRegion, viewport: (u32, u32)) -> Option<PixelRegion> {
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
fn visible_extent(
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

/// Extra slack around a changed command's bounds, in device pixels. Zero: `command_bounds` already
/// pads every supported command (rect fills and strokes by `reach + 2`, text rows by a full line,
/// shadows by their blur pad), so a second 24 px halo only widened a marquee outline into a solid box.
#[allow(dead_code)]
pub(crate) const TILE_DAMAGE_MARGIN_PX: i32 = 0;

/// Most exact strips the tile path paints directly. Above this the cost model chooses the strategy.
#[allow(dead_code)]
const TILE_EXACT_MAX_STRIPS: usize = 64;

/// A tile plan whose exact union covers more than this share of the viewport falls back to Full.
#[allow(dead_code)]
pub(crate) const TILE_DAMAGE_MAX_PERCENT: u64 = 50;

/// Cap on `rows * cols` for the LCS over the non-trimmed middle of two command lists. Above it the
/// planner gives up and the caller repaints Full.
const TILE_LCS_CELL_CAP: usize = 1 << 20;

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
/// the unmatched commands' bounds sees the same covering sequence in both. `None` when the middle
/// product exceeds [`TILE_LCS_CELL_CAP`].
#[allow(dead_code)]
fn unmatched_command_flags(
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
    if rows.saturating_mul(cols) > TILE_LCS_CELL_CAP {
        return None;
    }
    let width = cols + 1;
    // lcs[i * width + j]: longest common subsequence of a[i..] and b[j..].
    let mut lcs = vec![0u32; (rows + 1) * width];
    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            lcs[i * width + j] = if a[i] == b[j] {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }
    let mut old_changed = vec![true; old.len()];
    let mut new_changed = vec![true; new.len()];
    old_changed[..pre].fill(false);
    new_changed[..pre].fill(false);
    old_changed[old_end..].fill(false);
    new_changed[new_end..].fill(false);
    let (mut i, mut j) = (0, 0);
    while i < rows && j < cols {
        if a[i] == b[j] {
            old_changed[pre + i] = false;
            new_changed[pre + j] = false;
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            i += 1;
        } else {
            j += 1;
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

/// `a` minus `b` as at most four disjoint rects: the bands above and below the overlap, then the
/// left and right pieces beside it. Returns `a` unchanged when the two do not intersect.
#[allow(dead_code)]
fn subtract_region(a: PixelRegion, b: PixelRegion) -> Vec<PixelRegion> {
    if a.area() == 0 {
        return Vec::new();
    }
    // An empty `b` strictly inside `a` satisfies `intersects` (its ends are its
    // origin) yet removes nothing; without this guard the bands below overlap.
    if b.area() == 0 || !a.intersects(b) {
        return vec![a];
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
    let mut out = Vec::with_capacity(4);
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
    out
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
    for rect in rects {
        if rect.area() == 0 {
            continue;
        }
        let mut pieces = vec![rect];
        for existing in &out {
            pieces = pieces
                .iter()
                .flat_map(|piece| subtract_region(*piece, *existing))
                .collect();
        }
        out.extend(pieces);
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

/// Smallest region that covers both, for accumulating a damage plan.
pub(crate) fn merge_region(union: Option<PixelRegion>, bounds: PixelRegion) -> PixelRegion {
    match union {
        None => bounds,
        Some(u) => {
            // i64 grow arithmetic: `x + width as i32` overflows/wraps for width > i32::MAX,
            // and a union wider than u32::MAX saturates instead of wrapping the extent.
            let x0 = i64::from(u.x.min(bounds.x));
            let y0 = i64::from(u.y.min(bounds.y));
            let x1 = (i64::from(u.x) + i64::from(u.width))
                .max(i64::from(bounds.x) + i64::from(bounds.width));
            let y1 = (i64::from(u.y) + i64::from(u.height))
                .max(i64::from(bounds.y) + i64::from(bounds.height));
            PixelRegion {
                x: x0 as i32,
                y: y0 as i32,
                width: u32::try_from(x1 - x0).unwrap_or(u32::MAX),
                height: u32::try_from(y1 - y0).unwrap_or(u32::MAX),
            }
        }
    }
}

/// Smallest region that covers every command whose old or new form differs. Equal command
/// lists give `None`. Pixels outside the region see the same sequence of covering commands
/// in both lists, so they are unchanged.
pub(crate) fn diff_region_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> Option<PixelRegion> {
    if old.len() != new.len() {
        return None;
    }
    let mut union: Option<PixelRegion> = None;
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        for command in [before, after] {
            let bounds = command_bounds_at(command, viewport, scale)?;
            union = Some(merge_region(union, bounds));
        }
    }
    union
}

/// The changed middle of two lists whose lengths differ: the shared prefix and suffix are equal
/// command by command, so only the returned slices can hold a change. Comparing by index is
/// meaningless once a command was inserted or removed, because every later index shifts.
fn changed_command_spans<'a>(
    old: &'a [PaintCommand],
    new: &'a [PaintCommand],
) -> (&'a [PaintCommand], &'a [PaintCommand]) {
    let mut start = 0;
    while start < old.len() && start < new.len() && old[start] == new[start] {
        start += 1;
    }
    let (mut end_old, mut end_new) = (old.len(), new.len());
    while end_old > start && end_new > start && old[end_old - 1] == new[end_new - 1] {
        end_old -= 1;
        end_new -= 1;
    }
    (&old[start..end_old], &new[start..end_new])
}

/// [`diff_region`] for a changed command count too: a selection border added or removed by a
/// marquee toggle shifts every later command, so index pairing would report the whole tail.
/// Equal prefix and suffix commands are trimmed; the region covers every command left on
/// either side, so a pixel outside it is covered by the same command sequence in both lists.
pub(crate) fn diff_region_any_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> Option<PixelRegion> {
    if old.len() == new.len() {
        return diff_region_at(old, new, viewport, scale);
    }
    let (old_changed, new_changed) = changed_command_spans(old, new);
    // A clip push or pop changes how every later command is clipped, so the unchanged suffix
    // is not provably unchanged: fall back to a full repaint.
    if old_changed.iter().chain(new_changed).any(|command| {
        matches!(
            command,
            PaintCommand::PushClip { .. } | PaintCommand::PopClip
        )
    }) {
        return None;
    }
    let mut union: Option<PixelRegion> = None;
    for command in old_changed.iter().chain(new_changed) {
        let bounds = command_bounds_at(command, viewport, scale)?;
        union = Some(merge_region(union, bounds));
    }
    union
}

/// Outcome of comparing the backbuffer's command list with the rebuilt one, for the planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommandDiff {
    /// Same commands in the same order: the backbuffer already shows them.
    Identical,
    /// Commands differ. `None` when a changed command has no supported bounds, or (unequal lengths)
    /// a clip push or pop sits in the changed span, so the caller must repaint Full.
    Changed(Option<PixelRegion>),
}

/// Equivalent to `old == new` followed by [`diff_region_any_at`], in one walk. For equal-length
/// lists the pairs are compared once and the bounds of the differing pairs are unioned in the same
/// pass; the result equals [`diff_region_at`] for the differing case and `Identical` for the equal
/// case. Unequal lengths are always `Changed`, which is what `==` reports for them too.
pub(crate) fn diff_commands_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> CommandDiff {
    if old.len() != new.len() {
        return CommandDiff::Changed(diff_region_any_at(old, new, viewport, scale));
    }
    let mut union: Option<PixelRegion> = None;
    let mut changed = false;
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        changed = true;
        for command in [before, after] {
            let Some(bounds) = command_bounds_at(command, viewport, scale) else {
                return CommandDiff::Changed(None);
            };
            union = Some(merge_region(union, bounds));
        }
    }
    if changed {
        CommandDiff::Changed(union)
    } else {
        CommandDiff::Identical
    }
}

/// Exact changed-command bounds for interaction-only frames. Keeping each old/new bound separate
/// avoids repainting the empty space between two taskbar buttons when hover moves across the bar.
/// `None` means a command cannot be bounded or the lists differ structurally.
pub(crate) fn diff_command_regions_at(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> Option<Vec<PixelRegion>> {
    if old.len() != new.len() {
        return None;
    }
    let mut regions = Vec::new();
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        for command in [before, after] {
            if matches!(
                command,
                PaintCommand::PushClip { .. } | PaintCommand::PopClip
            ) {
                return None;
            }
            let bounds = command_bounds_at(command, viewport, scale)?;
            if !regions.contains(&bounds) {
                regions.push(bounds);
            }
        }
    }
    Some(disjoint_union(regions))
}

/// [`diff_region_at`] for an unscaled frame.
#[allow(dead_code)]
pub(crate) fn diff_region(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
) -> Option<PixelRegion> {
    diff_region_at(old, new, viewport, 1.0)
}

/// [`diff_region_any_at`] for an unscaled frame.
#[allow(dead_code)]
pub(crate) fn diff_region_any(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
) -> Option<PixelRegion> {
    diff_region_any_at(old, new, viewport, 1.0)
}

#[cfg(test)]
mod device_bounds_tests {
    use super::*;
    use flamewm_render_core::{Color, ImageTreatment};

    const VIEW: (u32, u32) = (200, 100);

    fn logical(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn region(x: i32, y: i32, width: u32, height: u32) -> PixelRegion {
        PixelRegion {
            x,
            y,
            width,
            height,
        }
    }

    fn ink() -> Color {
        Color {
            r: 1,
            g: 2,
            b: 3,
            a: 255,
        }
    }

    #[test]
    fn device_pixel_region_rounds_outward_at_each_scale() {
        let rect = logical(10.0, 10.0, 20.0, 10.0);
        // Unit scale is the logical rect with no guard.
        assert_eq!(
            device_pixel_region(rect, 1.0, VIEW),
            Some(region(10, 10, 20, 10))
        );
        // 1.25: {12.5, 12.5, 25, 12.5} grown by the 1 px guard -> {11.5, 11.5, 27, 14.5}.
        assert_eq!(
            device_pixel_region(rect, 1.25, VIEW),
            Some(region(11, 11, 28, 15))
        );
        // 1.5: {15, 15, 30, 15} grown by the guard -> {14, 14, 32, 17}.
        assert_eq!(
            device_pixel_region(rect, 1.5, VIEW),
            Some(region(14, 14, 32, 17))
        );
        // 2.0: {20, 20, 40, 20} grown by the guard -> {19, 19, 42, 22}.
        assert_eq!(
            device_pixel_region(rect, 2.0, VIEW),
            Some(region(19, 19, 42, 22))
        );
    }

    #[test]
    fn device_pixel_region_handles_fractional_rects() {
        // 3.3 * 1.5 = 4.95 and 1.1 * 1.5 = 1.65: the guarded span 3.95..7.6 rounds to columns 3..8.
        // 2.0 * 1.5 = 3.0 and 1.0 * 1.5 = 1.5: the guarded span 2.0..5.5 rounds to rows 2..6.
        assert_eq!(
            device_pixel_region(logical(3.3, 2.0, 1.1, 1.0), 1.5, VIEW),
            Some(region(3, 2, 5, 4))
        );
        // A rect that starts left of the window is clipped to the viewport origin.
        assert_eq!(
            device_pixel_region(logical(-5.0, -5.0, 10.0, 10.0), 1.0, VIEW),
            Some(region(0, 0, 5, 5))
        );
    }

    #[test]
    fn device_pixel_region_refuses_unusable_scale_and_empty_results() {
        let rect = logical(10.0, 10.0, 20.0, 10.0);
        assert_eq!(device_pixel_region(rect, 0.0, VIEW), None);
        assert_eq!(device_pixel_region(rect, -1.0, VIEW), None);
        assert_eq!(device_pixel_region(rect, f32::NAN, VIEW), None);
        assert_eq!(
            device_pixel_region(logical(300.0, 300.0, 5.0, 5.0), 1.25, VIEW),
            None
        );
    }

    #[test]
    fn unit_scale_bounds_match_the_logical_pads() {
        let fill = PaintCommand::FillRect {
            rect: logical(10.0, 10.0, 20.0, 10.0),
            color: ink(),
            radius: 0.0,
        };
        // Pad 2 px: {8, 8, 24, 14}, the same value the logical formula produced before scaling.
        assert_eq!(command_bounds(&fill, VIEW), Some(region(8, 8, 24, 14)));
        assert_eq!(
            command_bounds_at(&fill, VIEW, 1.0),
            command_bounds(&fill, VIEW)
        );
    }

    #[test]
    fn fill_and_stroke_bounds_follow_the_device_rect() {
        let fill = PaintCommand::FillRect {
            rect: logical(10.0, 10.0, 20.0, 10.0),
            color: ink(),
            radius: 0.0,
        };
        // 1.5: device {15, 15, 30, 15}, pad 2 -> {13, 13, 34, 19}.
        assert_eq!(
            command_bounds_at(&fill, VIEW, 1.5),
            Some(region(13, 13, 34, 19))
        );
        let stroke = PaintCommand::StrokeRect {
            rect: logical(10.0, 10.0, 20.0, 10.0),
            color: ink(),
            width: 1.0,
            radius: 0.0,
        };
        // 0.5: device {5, 5, 10, 5}; reach max(0.5, 0) = 0.5 -> pad 3 -> {2, 2, 16, 11}.
        assert_eq!(
            command_bounds_at(&stroke, VIEW, 0.5),
            Some(region(2, 2, 16, 11))
        );
    }

    #[test]
    fn text_bounds_use_the_device_size_and_origin() {
        let run = PaintCommand::Text {
            x: 10.0,
            y: 50.0,
            color: ink(),
            size: 10.0,
            weight: 400,
            text: "xyz".into(),
            family: None,
        };
        // 1.25: origin (12.5, 62.5), size 12.5 -> top 50, height 37.5 -> bottom 88. The top grows by
        // `text_top_pad` (em 13: ceil(3.25) + 1 = 5) to 45, so the height is 43; the run runs to the
        // right edge of the 200 px window.
        assert_eq!(
            command_bounds_at(&run, VIEW, 1.25),
            Some(region(0, 45, 200, 43))
        );
    }

    #[test]
    fn shadow_pad_uses_the_device_blur_radius() {
        let shadow = |blur: f32| PaintCommand::TextShadow {
            x: 50.0,
            y: 60.0,
            color: ink(),
            size: 12.0,
            weight: 400,
            blur_radius: blur,
            text: "label".into(),
            family: None,
        };
        // Unit scale: radius 2 -> pad ceil(6) + 8 = 14 around origin (50, 60), size 12 -> (24, 34).
        let unit = command_bounds_at(&shadow(2.0), VIEW, 1.0).expect("unit shadow");
        assert_eq!((unit.x, unit.y), (24, 34));
        // 2.0: device radius 4 -> pad 12 + 8 = 20 around origin (100, 120), size 24 -> (56, 76).
        let scaled = command_bounds_at(&shadow(2.0), VIEW, 2.0).expect("scaled shadow");
        assert_eq!((scaled.x, scaled.y), (56, 76));
    }

    #[test]
    fn image_bounds_scale_the_box_before_the_pad() {
        let image = PaintCommand::Image {
            rect: logical(10.4, 20.0, 30.0, 16.0),
            asset: 0,
            node: 0,
            revision: 0,
            treatment: ImageTreatment::Original,
            tint: None,
        };
        // 2.0: device box {20.8, 40, 60, 32}, one pixel of pad -> columns 19..82, rows 39..73.
        assert_eq!(
            command_bounds_at(&image, VIEW, 2.0),
            Some(region(19, 39, 63, 34))
        );
    }

    #[test]
    fn scaled_region_gate_is_opt_in() {
        assert!(!region_scaled_from_env(None));
        assert!(!region_scaled_from_env(Some("0")));
        assert!(region_scaled_from_env(Some("1")));
        assert!(region_scale_allowed(1.0));
        assert_eq!(region_scale_allowed(1.25), region_scaled_enabled());
    }
}

#[cfg(test)]
mod region_tests {
    use super::*;
    use flamewm_render_core::Color;

    const VIEW: (u32, u32) = (200, 100);

    fn fill(x: f32, y: f32, w: f32, h: f32, a: u8) -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect {
                x,
                y,
                width: w,
                height: h,
            },
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a,
            },
            radius: 0.0,
        }
    }

    #[test]
    fn resized_marquee_repaints_edge_strips_not_the_whole_box() {
        const VIEW: (u32, u32) = (400, 300);
        let old = vec![fill(100.0, 100.0, 40.0, 30.0, 128)];
        let new = vec![fill(100.0, 100.0, 60.0, 50.0, 128)];
        let whole = diff_region(&old, &new, VIEW).expect("box");
        let strips = stroke_coverage_xor(&old, &new, 1.0, whole, VIEW).expect("resized rect");
        let strip_area: u64 = strips.iter().map(|s| s.area()).sum();
        assert!(strip_area < whole.area());
        // The region both frames paint identically is never damaged.
        let core = PixelRegion {
            x: 110,
            y: 110,
            width: 20,
            height: 10,
        };
        assert!(strips.iter().all(|s| !s.intersects(core)));
        // A colour change is still exact damage: the whole rect, not a strip ring.
        let recoloured = vec![fill(100.0, 100.0, 40.0, 30.0, 255)];
        let changed =
            stroke_coverage_xor(&old, &recoloured, 1.0, whole, VIEW).expect("recoloured rect");
        assert!(!changed.is_empty());
    }

    #[test]
    fn one_hundred_pixel_changed_row_is_one_band() {
        let old = vec![fill(0.0, 0.0, 100.0, 1.0, 128)];
        let new = vec![fill(0.0, 0.0, 100.0, 1.0, 255)];
        let region = PixelRegion {
            x: 0,
            y: 0,
            width: 100,
            height: 1,
        };
        let strips = stroke_coverage_xor(&old, &new, 1.0, region, VIEW).expect("changed row");
        assert_eq!(
            strips,
            vec![region],
            "one contiguous 100px row must emit a single band"
        );
    }

    /// A close move paints two thin edge bands; a far jump paints two wider bands. The exact
    /// bands stay inside the bounded region whether or not the cost model batches them.
    #[test]
    fn strip_paint_adapts_to_sparse_or_dense_damage() {
        const VIEW: (u32, u32) = (400, 300);
        let plan = |dx: f32| {
            let old = vec![fill(100.0, 100.0, 40.0, 30.0, 128)];
            let new = vec![fill(100.0 + dx, 100.0, 40.0, 30.0, 128)];
            let region = diff_region(&old, &new, VIEW).expect("moved rect");
            let strips = stroke_coverage_xor(&old, &new, 1.0, region, VIEW).expect("moved strips");
            let painted = strips_for_paint(region, strips.clone());
            (region, strips, painted)
        };
        let (_close_region, close_strips, close) = plan(1.0);
        assert!(
            close_strips.len() > 1,
            "a one-pixel move keeps its edge bands"
        );
        assert!(!close.is_empty(), "the close move still paints");
        let (far_region, far_strips, far) = plan(25.0);
        assert!(!far.is_empty(), "a far jump still has exact damage");
        let area: u64 = far_strips.iter().map(|strip| strip.area()).sum();
        assert_eq!(
            area,
            25 * 30 * 2,
            "both moved edges are painted exactly once"
        );
        assert!(
            far_strips.iter().all(|strip| strip.x >= far_region.x
                && strip.y >= far_region.y
                && strip.x + strip.width as i32 <= far_region.x + far_region.width as i32
                && strip.y + strip.height as i32 <= far_region.y + far_region.height as i32),
            "no strip escapes the bounded region"
        );
    }

    /// Region paint must never silently skip a frame: no diff or an unsupported pair falls back to
    /// the caller's single region, and full latches still win over any strip plan.
    #[test]
    fn strip_fallback_guards_keep_the_region_and_full_paths() {
        const VIEW: (u32, u32) = (400, 300);
        let region = command_bounds(&fill(10.0, 10.0, 20.0, 20.0, 255), VIEW).expect("bounds");
        assert_eq!(strips_for_paint(region, Vec::new()), vec![region]);
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 255)];
        let new = vec![fill(11.0, 10.0, 20.0, 20.0, 255)];
        let input = RegionInput {
            old: Some(&old),
            new: &new,
            scale: 1.0,
            viewport: VIEW,
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent: true,
            interaction_only: true,
            full_latched: true,
            cache_valid: false,
            base_valid: true,
        };
        assert_eq!(plan_region_paint(input), RedrawPlan::Full);
    }

    #[test]
    fn cost_model_keeps_sparse_strips_and_merges_a_dense_overlapping_cluster() {
        const OUTPUT: u64 = 400 * 300;
        let sparse: Vec<PixelRegion> = (0..8)
            .map(|index| PixelRegion {
                x: index * 50,
                y: 10,
                width: 10,
                height: 10,
            })
            .collect();
        let bound = PixelRegion {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        };
        let kept = strips_for_paint_cost(bound, sparse.clone(), OUTPUT, DamageBuffer::fresh(), 10);
        assert_eq!(kept, sparse, "few disjoint clips stay precise");
        let dense: Vec<PixelRegion> = (0..300)
            .map(|index| PixelRegion {
                x: (index % 30) * 10,
                y: (index / 30) * 10,
                width: 100,
                height: 100,
            })
            .collect();
        let merged = strips_for_paint_cost(bound, dense, OUTPUT, DamageBuffer::fresh(), 100);
        assert_eq!(merged, vec![bound], "hundreds of overlapping clips merge");
    }

    #[test]
    fn cost_model_unknown_or_stale_buffer_falls_back_to_the_bounded_region() {
        const OUTPUT: u64 = 400 * 300;
        let sparse: Vec<PixelRegion> = (0..8)
            .map(|index| PixelRegion {
                x: index * 50,
                y: 10,
                width: 10,
                height: 10,
            })
            .collect();
        let bound = PixelRegion {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        };
        for buffer in [
            DamageBuffer::Unknown,
            DamageBuffer::Invalid,
            DamageBuffer::aged(flamewm_render_core::DAMAGE_BUFFER_AGE_LIMIT + 1),
        ] {
            let planned = strips_for_paint_cost(bound, sparse.clone(), OUTPUT, buffer, 10);
            assert_eq!(
                planned,
                vec![bound],
                "buffer={buffer:?} must not paint strips"
            );
        }
    }

    /// Production passes the real latch and command count, not `fresh()`/`0`: a tiny cheaper
    /// input-only frame stays a cursor clip, a final frame goes Full, and a stale base never
    /// extends the incremental chain. Every branch still paints the frame.
    #[test]
    fn production_damage_plan_uses_real_base_and_cost() {
        const VIEW: (u32, u32) = (400, 300);
        let cursor = PixelRegion {
            x: 100,
            y: 100,
            width: 16,
            height: 16,
        };
        let input = |base_valid, cost, cursor_only, final_frame| {
            plan_damage_paint(
                cursor,
                vec![cursor],
                VIEW,
                damage_buffer_from_base(base_valid),
                cost,
                cursor_only,
                final_frame,
            )
        };
        assert_eq!(
            input(true, 4, true, false),
            DamagePaintPlan::Regions(vec![cursor]),
            "cheap isolated pointer frame stays a precise clip"
        );
        assert_eq!(
            input(true, 4, true, true),
            DamagePaintPlan::Full,
            "a final frame cannot be a skipped cursor clip"
        );
        assert_eq!(
            input(false, 4, true, false),
            DamagePaintPlan::Full,
            "a region-painted base is not fresh"
        );
        assert_eq!(
            plan_damage_paint(
                cursor,
                vec![cursor],
                VIEW,
                flamewm_render_core::DamageBuffer::Unknown,
                4,
                false,
                false,
            ),
            DamagePaintPlan::Full,
            "unknown base must fall back conservatively"
        );
    }

    /// The cost model's `NoRender` is only valid at a whole-frame decision point. Once the caller
    /// has committed to a region frame, an empty strip list still returns the bounded region.
    #[test]
    fn production_damage_plan_never_drops_committed_damage() {
        const VIEW: (u32, u32) = (400, 300);
        let region = PixelRegion {
            x: 5,
            y: 5,
            width: 10,
            height: 10,
        };
        assert_eq!(
            plan_damage_paint(
                region,
                Vec::new(),
                VIEW,
                damage_buffer_from_base(true),
                0,
                false,
                false,
            ),
            DamagePaintPlan::Regions(vec![region])
        );
    }

    #[test]
    fn unchanged_list_has_no_region() {
        let list = vec![fill(0.0, 0.0, 10.0, 10.0, 255)];
        assert_eq!(diff_region(&list, &list, VIEW), None);
        assert_eq!(diff_region_any(&list, &list, VIEW), None);
    }

    /// Selecting an item inserts its highlight behind the icon: the command count changes, but
    /// only the item may repaint. Index pairing would report the whole tail; prefix/suffix
    /// trimming keeps the region on the item.
    #[test]
    fn selection_toggle_that_inserts_a_command_repaints_only_that_item() {
        const VIEW: (u32, u32) = (400, 300);
        let icon = fill(100.0, 100.0, 40.0, 30.0, 255);
        let old = vec![fill(0.0, 0.0, 400.0, 300.0, 255), icon.clone()];
        let mut new = old.clone();
        new.insert(1, fill(100.0, 100.0, 40.0, 30.0, 40));
        let region = diff_region_any(&old, &new, VIEW).expect("inserted command");
        assert_eq!(
            region,
            command_bounds(&icon.clone(), VIEW).expect("icon bounds")
        );
        assert!(region.area() * 10 < u64::from(VIEW.0) * u64::from(VIEW.1));
        // Removing it again plans the same item rect.
        assert_eq!(diff_region_any(&new, &old, VIEW), Some(region));
    }

    #[test]
    fn appended_command_trims_the_equal_prefix() {
        let base = vec![
            fill(0.0, 0.0, 10.0, 10.0, 255),
            fill(20.0, 0.0, 10.0, 10.0, 255),
        ];
        let mut longer = base.clone();
        longer.push(fill(40.0, 0.0, 10.0, 10.0, 255));
        let expected = command_bounds(&longer[2], VIEW).expect("new command bounds");
        assert_eq!(diff_region_any(&base, &longer, VIEW), Some(expected));
        assert_eq!(diff_region_any(&longer, &base, VIEW), Some(expected));
    }

    #[test]
    fn equal_lengths_use_the_pair_diff() {
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 255)];
        let new = vec![fill(11.0, 10.0, 20.0, 20.0, 255)];
        assert_eq!(
            diff_region_any(&old, &new, VIEW),
            diff_region(&old, &new, VIEW)
        );
    }

    #[test]
    fn one_moved_rect_covers_old_and_new_only() {
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 255)];
        let new = vec![fill(11.0, 10.0, 20.0, 20.0, 255)];
        let region = diff_region(&old, &new, VIEW).expect("moved rect");
        // Padding is 2px: old bounds start at 10-2=8, new bounds end at 11+20+2=33 on x.
        assert_eq!(region.x, 8);
        assert_eq!(region.y, 8);
        assert_eq!(region.x + region.width as i32, 33);
        assert!(region.area() < (VIEW.0 * VIEW.1) as u64 / 10);
    }

    /// A rebuilt scene that is identical to the one already in the backbuffer must not paint, but
    /// only when input alone asked for the redraw. This is what a pointer move over a node with no
    /// hover style produces; repainting it would redraw the whole window to the same pixels.
    /// A document change or latched damage must still repaint, because equal command fields are not
    /// proof that the pixels behind a retained asset are current.
    /// Menu hover changes one row's fill; the region must stay on that row (plus the 2px pad),
    /// not the whole menu.
    #[test]
    fn menu_hover_row_repaints_only_that_row() {
        let rows: Vec<_> = (0..10)
            .map(|i| fill(0.0, i as f32 * 10.0, 100.0, 10.0, 255))
            .collect();
        let mut hovered = rows.clone();
        hovered[3] = fill(0.0, 30.0, 100.0, 10.0, 128);
        let region = diff_region(&rows, &hovered, VIEW).expect("hovered row");
        assert_eq!(region.y, 28);
        assert_eq!(region.y + region.height as i32, 42);
        assert!(region.area() * 5 < (VIEW.0 * VIEW.1) as u64);
    }

    /// Hovering a translucent tray item over an unchanged blurred panel backdrop repaints only its
    /// rect: each region restores the surface backdrop before the commands replay, so the blend
    /// under the hover equals the full paint's. Before this gate the surface backdrop forced Full.
    #[test]
    fn hover_over_translucent_tray_item_repaints_only_its_region() {
        let panel = |hover_alpha: u8| {
            vec![
                fill(0.0, 0.0, 200.0, 40.0, 255),
                fill(150.0, 5.0, 30.0, 30.0, hover_alpha),
            ]
        };
        let old = panel(16);
        let new = panel(64);
        let input = RegionInput {
            old: Some(&old),
            new: &new,
            scale: 1.0,
            viewport: VIEW,
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent: region_translucent(false, false, true, true),
            interaction_only: true,
            full_latched: false,
            cache_valid: false,
            base_valid: true,
        };
        let RedrawPlan::Region(region) = plan_region_paint(input) else {
            panic!("translucent hover over unchanged surface backdrop must take the region path");
        };
        assert_eq!((region.x, region.y), (148, 3));
        assert!(region.area() * 5 < (VIEW.0 * VIEW.1) as u64);
    }

    /// Negative: the same hover after the surface backdrop changed samples pixels the region does
    /// not cover, so the plan stays Full.
    #[test]
    fn hover_over_translucent_tray_item_with_changed_backdrop_repaints_full() {
        let old = vec![fill(150.0, 5.0, 30.0, 30.0, 16)];
        let new = vec![fill(150.0, 5.0, 30.0, 30.0, 64)];
        let input = RegionInput {
            old: Some(&old),
            new: &new,
            scale: 1.0,
            viewport: VIEW,
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: false,
            translucent: region_translucent(false, false, true, false),
            interaction_only: true,
            full_latched: false,
            cache_valid: false,
            base_valid: true,
        };
        assert_eq!(plan_region_paint(input), RedrawPlan::Full);
    }

    /// A marquee overlay that grows by one column per tick covers its old and new extent only.
    #[test]
    fn marquee_growth_repaints_old_and_new_extent_only() {
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
        let new = vec![fill(10.0, 10.0, 30.0, 20.0, 128)];
        let region = diff_region(&old, &new, VIEW).expect("marquee growth");
        assert_eq!(region.x, 8);
        assert_eq!(region.x + region.width as i32, 42);
        assert!(region.area() * 5 < (VIEW.0 * VIEW.1) as u64);
    }

    #[test]
    fn identical_rebuild_plans_skip() {
        let list = vec![
            fill(0.0, 0.0, 10.0, 10.0, 255),
            fill(20.0, 20.0, 5.0, 5.0, 255),
        ];
        let input = RegionInput {
            old: Some(&list),
            new: &list,
            scale: 1.0,
            viewport: VIEW,
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent: true,
            interaction_only: true,
            full_latched: false,
            cache_valid: false,
            base_valid: true,
        };
        assert_eq!(plan_region_paint(input), RedrawPlan::Skip);
        // The same commands, but a document change or latched damage asked for the repaint: the
        // pixels behind a retained asset may have changed even though the fields compare equal.
        assert_eq!(
            plan_region_paint(RegionInput {
                interaction_only: false,
                ..input
            }),
            RedrawPlan::Full
        );
        // A latched full repaint still wins: Expose and resize must repaint.
        assert_eq!(
            plan_region_paint(RegionInput {
                full_latched: true,
                ..input
            }),
            RedrawPlan::Full
        );
    }

    fn marquee_input<'a>(
        old: &'a [PaintCommand],
        new: &'a [PaintCommand],
        base_valid: bool,
    ) -> RegionInput<'a> {
        RegionInput {
            old: Some(old),
            new,
            scale: 1.0,
            viewport: VIEW,
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent: true,
            interaction_only: false,
            full_latched: false,
            cache_valid: false,
            base_valid,
        }
    }

    /// Consecutive region frames chain: each Region paint leaves the planning base valid, so the
    /// next motion frame plans Region instead of `base_invalid` Full. The Expose latch is checked in
    /// render/present.rs (`expose_after_a_completed_region_redraw_repaints`).
    #[test]
    fn consecutive_region_frames_stay_region() {
        let mut base_valid = true;
        let mut old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
        for step in 1..=4 {
            let new = vec![fill(10.0 + step as f32, 10.0, 20.0, 20.0, 128)];
            let plan = plan_region_paint(marquee_input(&old, &new, base_valid));
            assert!(
                matches!(plan, RedrawPlan::Region(_)),
                "motion frame {step} must stay Region, got {plan:?}"
            );
            base_valid = planning_base_after_paint(plan);
            old = new;
        }
        assert!(base_valid, "the chain keeps a valid planning base");
        assert_eq!(
            plan_region_paint(marquee_input(&old, &old, false)),
            RedrawPlan::Full,
            "an unknown base still plans Full"
        );
    }

    /// Expose and resize keep forcing Full even while the planning base is valid.
    #[test]
    fn expose_and_resize_still_force_full_after_region_frames() {
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
        let new = vec![fill(11.0, 10.0, 20.0, 20.0, 128)];
        assert_eq!(
            plan_region_paint(RegionInput {
                full_latched: true,
                ..marquee_input(&old, &new, true)
            }),
            RedrawPlan::Full,
            "a latched Expose or resize repaint is Full"
        );
        assert_eq!(
            plan_region_paint(RegionInput {
                viewport_unchanged: false,
                ..marquee_input(&old, &new, true)
            }),
            RedrawPlan::Full,
            "a resized viewport is Full"
        );
    }

    /// A marquee whose old and new boxes sit far apart: the bounding box covers the whole viewport,
    /// but the exact changed strips are two small rects. The plan is Region and the strips stay
    /// precise; only a strip union over half the viewport goes Full.
    #[test]
    fn large_marquee_bounding_box_plans_region_on_exact_strips() {
        let old = vec![fill(0.0, 0.0, 10.0, 10.0, 128)];
        let new = vec![fill(180.0, 90.0, 10.0, 10.0, 128)];
        let plan = plan_region_paint(marquee_input(&old, &new, true));
        let RedrawPlan::Region(region) = plan else {
            panic!("large bounding box must still plan Region, got {plan:?}");
        };
        let strips = vec![
            PixelRegion {
                x: 0,
                y: 0,
                width: 10,
                height: 10,
            },
            PixelRegion {
                x: 180,
                y: 90,
                width: 10,
                height: 10,
            },
        ];
        assert_eq!(
            plan_damage_paint(
                region,
                strips.clone(),
                VIEW,
                damage_buffer_from_base(true),
                4,
                false,
                false,
            ),
            DamagePaintPlan::Regions(strips),
            "thin exact strips stay precise"
        );
        let wide = vec![PixelRegion {
            x: 0,
            y: 0,
            width: 200,
            height: 60,
        }];
        assert_eq!(
            plan_damage_paint(
                region,
                wide,
                VIEW,
                damage_buffer_from_base(true),
                4,
                false,
                false,
            ),
            DamagePaintPlan::Full,
            "exact damage over half the viewport still repaints in full"
        );
    }

    #[test]
    fn base_latch_kill_switch_parses_only_zero_as_off() {
        assert!(region_base_latch_from_env(None), "default on");
        assert!(region_base_latch_from_env(Some("1")));
        assert!(region_base_latch_from_env(Some("")));
        assert!(
            !region_base_latch_from_env(Some("0")),
            "=0 restores the old behaviour"
        );
    }

    /// With the latch off a Region paint invalidates the base (old behaviour); Full and Skip always
    /// leave a valid base.
    #[test]
    fn latch_off_restores_base_invalidation_after_region() {
        let region = PixelRegion {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        };
        assert!(!planning_base_after_paint_with(
            RedrawPlan::Region(region),
            false
        ));
        assert!(planning_base_after_paint_with(
            RedrawPlan::Region(region),
            true
        ));
        assert!(planning_base_after_paint_with(RedrawPlan::Full, false));
        assert!(planning_base_after_paint_with(RedrawPlan::Skip, false));
    }

    /// Attribution follows the planner's gate order: only a clean input whose sole blocker is the
    /// invalid base is counted.
    #[test]
    fn base_invalid_attribution_matches_the_planner_gate_order() {
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
        let new = vec![fill(11.0, 10.0, 20.0, 20.0, 128)];
        let mut counters = RedrawCounters::default();
        counters.note_plan_input(&marquee_input(&old, &new, false));
        assert_eq!(counters.base_invalid_plans, 1);
        counters.note_plan_input(&marquee_input(&old, &new, true));
        counters.note_plan_input(&RegionInput {
            full_latched: true,
            ..marquee_input(&old, &new, false)
        });
        counters.note_plan_input(&RegionInput {
            viewport_unchanged: false,
            ..marquee_input(&old, &new, false)
        });
        assert_eq!(
            counters.base_invalid_plans, 1,
            "other Full reasons are not base_invalid"
        );
    }

    /// The gesture-end scrub: the release frame plans Full once, and the next motion frame is back on
    /// the Region chain because a Full paint leaves a valid base.
    #[test]
    fn gesture_end_scrub_forces_exactly_one_full() {
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
        let new = vec![fill(11.0, 10.0, 20.0, 20.0, 128)];
        assert!(pointer_gesture_ended(true, Some(3), None));
        assert!(
            !pointer_gesture_ended(true, None, None),
            "no press, no gesture end"
        );
        assert!(
            !pointer_gesture_ended(true, Some(3), Some(3)),
            "still pressed"
        );
        assert!(
            !pointer_gesture_ended(false, Some(3), None),
            "only the desktop scrubs"
        );
        let scrub = plan_region_paint(RegionInput {
            full_latched: true,
            ..marquee_input(&old, &new, true)
        });
        assert_eq!(scrub, RedrawPlan::Full);
        let base = planning_base_after_paint(scrub);
        let next = vec![fill(12.0, 10.0, 20.0, 20.0, 128)];
        assert!(matches!(
            plan_region_paint(marquee_input(&new, &next, base)),
            RedrawPlan::Region(_)
        ));
    }

    /// Counters separate Full and Region frames for before/after comparison.
    #[test]
    fn counters_split_full_and_region_frames() {
        let mut counters = RedrawCounters::default();
        let region = PixelRegion {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        counters.record(RedrawPlan::Full, (200, 100), 5, true);
        counters.record(RedrawPlan::Region(region), (200, 100), 2, false);
        counters.record(RedrawPlan::Region(region), (200, 100), 2, false);
        counters.record(RedrawPlan::Skip, (200, 100), 0, false);
        assert_eq!(counters.frames, 4);
        assert_eq!(counters.full_frames, 1);
        assert_eq!(counters.region_frames, 2);
        assert_eq!(counters.clip_area_px, 20000 + 100 + 100);
    }

    /// A hover style that adds a command (for example a border) changes the command count. That
    /// is a real change and must repaint on pointer input, never be mistaken for "identical".
    /// Prefix/suffix trimming keeps the repaint on the added command, not the whole window.
    #[test]
    fn hover_that_adds_a_command_repaints_its_region_on_input() {
        let old = vec![fill(0.0, 0.0, 10.0, 10.0, 255)];
        let new = vec![
            fill(0.0, 0.0, 10.0, 10.0, 255),
            fill(0.0, 0.0, 10.0, 10.0, 128),
        ];
        assert_eq!(
            plan_region_paint(RegionInput {
                old: Some(&old),
                new: &new,
                scale: 1.0,
                viewport: VIEW,
                enabled: true,
                viewport_unchanged: true,
                backdrops: false,
                surface_backdrop_unchanged: true,
                translucent: true,
                interaction_only: true,
                full_latched: false,
                cache_valid: false,
                base_valid: true,
            }),
            RedrawPlan::Region(command_bounds(&new[1], VIEW).expect("added command bounds"))
        );
    }

    /// The scrollbar track carries a hit target but paints nothing here (the trough and thumb are
    /// ordinary fills). It must not disqualify a frame from region painting: a single unsupported
    /// command forces `Full`, so a window with a scrollbar would repaint in full forever.
    #[test]
    fn scrollbar_track_is_a_no_pixel_command() {
        assert!(no_pixel_command(&PaintCommand::ScrollbarTrack {
            rect: Rect {
                x: 193.0,
                y: 47.0,
                width: 8.0,
                height: 415.0,
            },
            horizontal: false,
        }));
        assert!(no_pixel_command(&PaintCommand::PopClip));
        assert!(!no_pixel_command(&fill(0.0, 0.0, 5.0, 5.0, 255)));
        assert!(region_supported(
            &PaintCommand::ScrollbarTrack {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 8.0,
                    height: 10.0,
                },
                horizontal: false,
            },
            false,
        ));
    }

    #[test]
    fn translucent_or_text_commands_are_ineligible() {
        assert!(!region_eligible(
            &[fill(0.0, 0.0, 5.0, 5.0, 128)],
            1.0,
            false
        ));
        assert!(
            region_eligible(&[fill(0.0, 0.0, 5.0, 5.0, 128)], 1.0, true),
            "translucent fill over a stable backdrop"
        );
        assert!(!region_eligible(
            &[fill(0.0, 0.0, 5.0, 5.0, 255)],
            1.5,
            false
        ));
        assert!(!region_eligible(&[], 1.0, false));
        let text = PaintCommand::PushClip {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 1.0,
            },
        };
        assert!(region_eligible(&[text], 1.0, false));
        assert!(region_eligible(
            &[fill(0.0, 0.0, 5.0, 5.0, 255)],
            1.0,
            false
        ));
        let shadow = PaintCommand::TextShadow {
            x: 0.0,
            y: 0.0,
            color: Color {
                r: 0,
                g: 0,
                b: 0,
                a: 128,
            },
            size: 12.0,
            weight: 400,
            blur_radius: 2.0,
            text: "x".into(),
            family: None,
        };
        assert!(!region_eligible(&[shadow], 1.0, false));
        let text = |alpha| PaintCommand::Text {
            x: 4.0,
            y: 20.0,
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: alpha,
            },
            size: 12.0,
            weight: 400,
            text: "ab".into(),
            family: None,
        };
        assert!(region_eligible(&[text(255)], 1.0, false));
        assert!(!region_eligible(&[text(128)], 1.0, false));
    }

    #[test]
    fn text_bounds_cover_the_glyph_box_to_the_viewport_edge() {
        let run = PaintCommand::Text {
            x: 10.0,
            y: 50.0,
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
            size: 10.0,
            weight: 400,
            text: "xyz".into(),
            family: None,
        };
        let bounds = command_bounds(&run, VIEW).expect("opaque text is bounded");
        // Top: 50 - size 10 - top pad 4 (em 10: ceil(2.5) + 1) = 36.
        assert_eq!((bounds.x, bounds.y), (0, 36));
        assert_eq!(bounds.x + bounds.width as i32, 200);
        assert_eq!(bounds.y + bounds.height as i32, 70);
    }

    #[test]
    fn text_bounds_cover_ink_above_one_em() {
        let run = PaintCommand::Text {
            x: 10.0,
            y: 50.0,
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
            size: 20.0,
            weight: 400,
            text: "Ag".into(),
            family: None,
        };
        // Ink up to 1.25 em (25 px) above the baseline at y = 50 must fall inside the bound. The top
        // is 50 - 20 - 6 (ceil(0.25 * 20) + 1) = 24.
        let bounds = command_bounds(&run, VIEW).expect("opaque text is bounded");
        assert!(
            bounds.y <= 50 - 25,
            "top row {} misses 1.25 em ink",
            bounds.y
        );
        assert_eq!(bounds.y, 24);
    }

    #[test]
    fn text_bounds_clamp_to_the_top_edge() {
        let run = |y| PaintCommand::Text {
            x: 10.0,
            y,
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
            size: 10.0,
            weight: 400,
            text: "xyz".into(),
            family: None,
        };
        // y = 2: top pad 4 (em 10), so the top is 2 - 10 - 4 = -12 and the height 34. The top clamps to
        // row 0 and the bottom stays at y + 2 * size = 22, the same as before the pad was added.
        assert_eq!(
            command_bounds(&run(2.0), VIEW),
            Some(PixelRegion {
                x: 0,
                y: 0,
                width: 200,
                height: 22,
            })
        );
        // y = -100: the bottom is -100 + 2 * size = -80, above the viewport, so the bound is empty.
        assert_eq!(command_bounds(&run(-100.0), VIEW), None);
    }

    #[test]
    fn moved_translucent_rect_over_unchanged_backdrop_stays_region() {
        let old = vec![fill(10.0, 10.0, 20.0, 20.0, 128)];
        let new = vec![fill(12.0, 10.0, 20.0, 20.0, 128)];
        let input = |translucent| RegionInput {
            old: Some(old.as_slice()),
            new: new.as_slice(),
            scale: 1.0,
            viewport: VIEW,
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent,
            interaction_only: false,
            full_latched: false,
            cache_valid: false,
            base_valid: true,
        };
        assert!(
            matches!(plan_region_paint(input(true)), RedrawPlan::Region(_)),
            "translucent move over an unchanged window backdrop must stay region"
        );
        assert_eq!(
            plan_region_paint(input(false)),
            RedrawPlan::Full,
            "without a stable backdrop the translucent move must repaint in full"
        );
    }

    #[test]
    fn length_change_falls_back() {
        let one = vec![fill(0.0, 0.0, 5.0, 5.0, 255)];
        let two = vec![fill(0.0, 0.0, 5.0, 5.0, 255), fill(9.0, 9.0, 5.0, 5.0, 255)];
        assert_eq!(diff_region(&one, &two, VIEW), None);
        // The any-length planner still bounds the appended command.
        let region = diff_region_any(&one, &two, VIEW).expect("bounded");
        assert_eq!(region, command_bounds(&two[1], VIEW).expect("bounds"));
    }

    #[test]
    fn an_inserted_clip_falls_back_to_full() {
        let old = vec![fill(0.0, 0.0, 100.0, 100.0, 255)];
        let new = vec![
            PaintCommand::PushClip {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
            },
            fill(0.0, 0.0, 100.0, 100.0, 255),
            PaintCommand::PopClip,
        ];
        assert_eq!(diff_region_any(&old, &new, VIEW), None);
    }

    #[test]
    fn bounds_clip_to_viewport() {
        let edge = fill(-2.0, 95.0, 4.0, 4.0, 255);
        let bounds = command_bounds(&edge, VIEW).expect("supported");
        assert_eq!(bounds.x, 0);
        assert_eq!(bounds.y + bounds.height as i32, 100);
    }

    fn image(x: f32, y: f32, w: f32, h: f32) -> PaintCommand {
        PaintCommand::Image {
            rect: Rect {
                x,
                y,
                width: w,
                height: h,
            },
            asset: 0,
            node: 0,
            revision: 0,
            treatment: flamewm_render_core::ImageTreatment::Original,
            tint: None,
        }
    }

    fn shadow(x: f32, y: f32, blur: f32) -> PaintCommand {
        PaintCommand::TextShadow {
            x,
            y,
            color: Color {
                r: 0,
                g: 0,
                b: 0,
                a: 160,
            },
            size: 12.0,
            weight: 400,
            blur_radius: blur,
            text: "label".into(),
            family: None,
        }
    }

    #[test]
    fn images_and_shadows_need_a_stable_backdrop() {
        // Images and shadows blend over the scene beneath them, like translucent fills.
        assert!(!region_eligible(&[image(0.0, 0.0, 8.0, 8.0)], 1.0, false));
        assert!(region_eligible(&[image(0.0, 0.0, 8.0, 8.0)], 1.0, true));
        assert!(!region_eligible(&[shadow(4.0, 20.0, 2.0)], 1.0, false));
        assert!(region_eligible(&[shadow(4.0, 20.0, 2.0)], 1.0, true));
        // Scaled scenes keep the Full path for every command.
        assert!(!region_eligible(&[image(0.0, 0.0, 8.0, 8.0)], 2.0, true));
    }

    #[test]
    fn translucent_text_needs_a_stable_backdrop() {
        let run = |alpha| PaintCommand::Text {
            x: 4.0,
            y: 20.0,
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: alpha,
            },
            size: 12.0,
            weight: 400,
            family: None,
            text: "ab".into(),
        };
        assert!(!region_eligible(&[run(128)], 1.0, false));
        assert!(region_eligible(&[run(128)], 1.0, true));
    }

    #[test]
    fn image_bounds_cover_the_rect_and_its_edge() {
        let bounds = command_bounds(&image(10.4, 20.0, 30.0, 16.0), VIEW).expect("image");
        assert!(bounds.x <= 10 && bounds.x + bounds.width as i32 >= 41);
        assert!(bounds.y <= 19 && bounds.y + bounds.height as i32 >= 37);
    }

    #[test]
    fn shadow_bounds_cover_the_blur_mask_on_both_sides() {
        let bounds = command_bounds(&shadow(50.0, 60.0, 2.0), VIEW).expect("shadow");
        // The coverage mask reaches `ceil(3 * blur) + 8` past the glyph box; `size` is 12, blur 2, so
        // pad = 6 + 8 = 14. Left and top: 50 - 12 - 14 = 24, 60 - 12 - 14 = 34. Bottom: y + 3 * size + pad
        // = 110, which the 100 px `region_tests` window clips to its edge.
        assert_eq!((bounds.x, bounds.y), (24, 34));
        assert_eq!(bounds.x + bounds.width as i32, VIEW.0 as i32);
        assert_eq!(bounds.y + bounds.height as i32, VIEW.1 as i32);
    }

    #[test]
    fn moved_image_region_is_old_union_new() {
        let old = vec![image(0.0, 0.0, 16.0, 16.0)];
        let new = vec![image(40.0, 0.0, 16.0, 16.0)];
        let region = diff_region(&old, &new, VIEW).expect("moved image");
        assert!(region.x <= 0 && region.x + region.width as i32 >= 56);
        assert!(region.area() < (VIEW.0 * VIEW.1) as u64 / 4);
    }

    fn text_run(x: f32, y: f32, text: &str) -> PaintCommand {
        PaintCommand::Text {
            x,
            y,
            color: Color {
                r: 10,
                g: 20,
                b: 30,
                a: 255,
            },
            size: 12.0,
            weight: 400,
            text: text.into(),
            family: None,
        }
    }

    /// True when the strips paint every pixel of `bounds`.
    fn union_covers(strips: &[PixelRegion], bounds: PixelRegion) -> bool {
        for y in bounds.y..bounds.y + bounds.height as i32 {
            for x in bounds.x..bounds.x + bounds.width as i32 {
                let inside = strips.iter().any(|strip| {
                    x >= strip.x
                        && y >= strip.y
                        && x < strip.x + strip.width as i32
                        && y < strip.y + strip.height as i32
                });
                if !inside {
                    return false;
                }
            }
        }
        true
    }

    fn view_region() -> PixelRegion {
        PixelRegion {
            x: 0,
            y: 0,
            width: VIEW.0,
            height: VIEW.1,
        }
    }

    /// Regression for #41: two changed images at opposite corners used to repaint their whole
    /// bounding box. Their bounds strips must stay local and still cover both changes.
    #[test]
    fn separated_image_edits_stay_local_strips() {
        let old = vec![image(2.0, 2.0, 10.0, 10.0), image(180.0, 80.0, 10.0, 10.0)];
        let new = vec![image(4.0, 4.0, 10.0, 10.0), image(176.0, 78.0, 10.0, 10.0)];
        let boxed = diff_region(&old, &new, VIEW).expect("bounded image diff");
        let strips = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("bounds strips");
        assert!(
            strips.len() >= 2,
            "one strip per separated edit: {strips:?}"
        );
        let covered: u64 = strips.iter().map(|strip| strip.area()).sum();
        assert!(
            covered * 4 < boxed.area(),
            "strips cover {covered} of the {} px bounding box",
            boxed.area()
        );
        for command in old.iter().chain(&new) {
            let bounds = command_bounds(command, VIEW).expect("image bounds");
            assert!(
                union_covers(&strips, bounds),
                "{bounds:?} must be repainted"
            );
        }
    }

    /// Regression for #41: the rect rasterizer refuses text, so a text edit used to have no strips
    /// at all. Bounds strips must cover the run and skip the empty middle of the frame.
    #[test]
    fn text_edits_get_strips_instead_of_the_bounding_box() {
        let old = vec![
            text_run(4.0, 20.0, "left one"),
            text_run(150.0, 80.0, "right one"),
        ];
        let new = vec![
            text_run(4.0, 20.0, "left two"),
            text_run(150.0, 80.0, "right two"),
        ];
        // The rasterizer cannot model a text run, which is why the planner used the whole box.
        assert_eq!(
            stroke_coverage_xor(&old, &new, 1.0, view_region(), VIEW),
            None
        );
        let boxed = diff_region(&old, &new, VIEW).expect("bounded text diff");
        let strips = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("text strips");
        assert!(!strips.is_empty());
        // The dispatcher the region path calls must take the bounds fallback for text.
        let mut dispatched = Vec::new();
        region_strips_into(&old, &new, 1.0, boxed, VIEW, &mut dispatched)
            .expect("text lists get bounds strips");
        assert_eq!(dispatched, strips);
        let covered: u64 = strips.iter().map(|strip| strip.area()).sum();
        assert!(
            covered < boxed.area(),
            "strips cover {covered} of the {} px bounding box",
            boxed.area()
        );
        for command in old.iter().chain(&new) {
            let bounds = command_bounds(command, VIEW).expect("text bounds");
            assert!(
                union_covers(&strips, bounds),
                "{bounds:?} must be repainted"
            );
        }
    }

    /// The dispatcher keeps the exact per-pixel XOR for rect-only lists and only falls back to
    /// bounds when the rasterizer cannot model the list.
    #[test]
    fn region_strips_keeps_the_exact_xor_for_rect_lists() {
        let old = vec![fill(10.0, 10.0, 40.0, 20.0, 255)];
        let new = vec![fill(10.0, 10.0, 50.0, 20.0, 255)];
        let mut dispatch = Vec::new();
        region_strips_into(&old, &new, 1.0, view_region(), VIEW, &mut dispatch)
            .expect("rect lists are rasterizable");
        assert_eq!(
            Some(dispatch),
            stroke_coverage_xor(&old, &new, 1.0, view_region(), VIEW)
        );
    }

    /// Overlapping old and new bounds of one moved run must be decomposed, never emitted twice: a
    /// translucent region paint blends per rect, so an overlap would blend the pixel twice.
    #[test]
    fn bounds_strips_never_overlap() {
        let old = vec![text_run(20.0, 40.0, "moved")];
        let new = vec![text_run(26.0, 44.0, "moved")];
        let strips = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("moved text");
        assert!(
            strips.len() > 1,
            "overlapping bounds must split: {strips:?}"
        );
        for (index, first) in strips.iter().enumerate() {
            for second in &strips[index + 1..] {
                assert!(!first.intersects(*second), "{first:?} overlaps {second:?}");
            }
        }
    }

    /// A changed clip command re-clips every later command, so it cannot be expressed as strips;
    /// the caller keeps its bounded region. A list with no bound at all is refused the same way.
    #[test]
    fn bounds_strips_refuse_unbounded_and_clip_changes() {
        let old = vec![fill(0.0, 0.0, 100.0, 100.0, 255)];
        let new = vec![
            PaintCommand::PushClip {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
            },
            fill(0.0, 0.0, 100.0, 100.0, 255),
            PaintCommand::PopClip,
        ];
        assert_eq!(command_bounds_strips_at(&old, &new, 1.0, VIEW), None);
        let unbounded = vec![PaintCommand::ScrollbarTrack {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            horizontal: false,
        }];
        assert_eq!(command_bounds_strips_at(&unbounded, &[], 1.0, VIEW), None);
    }

    /// One text side is enough to leave the rect rasterizer: a rect-only old list against a text new
    /// list must take the bounds strips, the same ones a text-vs-text pair of that shape gets.
    #[test]
    fn mixed_rect_and_text_lists_take_bounds_strips() {
        let old = vec![fill(10.0, 10.0, 40.0, 20.0, 255)];
        let new = vec![text_run(10.0, 10.0, "mixed")];
        let expected = command_bounds_strips_at(&old, &new, 1.0, VIEW).expect("bounds strips");
        let mut dispatched = Vec::new();
        region_strips_into(&old, &new, 1.0, view_region(), VIEW, &mut dispatched)
            .expect("mixed lists take bounds strips");
        assert!(!expected.is_empty());
        assert_eq!(dispatched, expected);
    }

    /// Too many changed commands are refused rather than passed through as overlapping strips: 33
    /// changed pairs give 66 bounds, more than the exact-strip path can paint.
    #[test]
    fn bounds_strips_refuse_more_changes_than_the_cap() {
        let old: Vec<PaintCommand> = (0..TILE_EXACT_MAX_STRIPS / 2 + 1)
            .map(|i| text_run(4.0, i as f32, "old"))
            .collect();
        let new: Vec<PaintCommand> = (0..TILE_EXACT_MAX_STRIPS / 2 + 1)
            .map(|i| text_run(4.0, i as f32, "new"))
            .collect();
        assert_eq!(command_bounds_strips_at(&old, &new, 1.0, VIEW), None);
    }
}

#[cfg(test)]
mod stroke_coverage_tests {
    use super::*;
    use std::collections::HashSet;

    const VIEW: (u32, u32) = (200, 120);

    fn full_region() -> PixelRegion {
        PixelRegion {
            x: 0,
            y: 0,
            width: VIEW.0,
            height: VIEW.1,
        }
    }

    fn fill(rect: Rect, color: Color, radius: f32) -> PaintCommand {
        PaintCommand::FillRect {
            rect,
            color,
            radius,
        }
    }

    fn stroke(rect: Rect, color: Color, radius: f32, width: f32) -> PaintCommand {
        PaintCommand::StrokeRect {
            rect,
            color,
            radius,
            width,
        }
    }

    #[derive(Clone, Copy)]
    enum Shape {
        Fill {
            rect: Rect,
            color: Color,
            radius: u32,
        },
        Stroke {
            rect: Rect,
            color: Color,
            radius: u32,
            thickness: u32,
        },
    }

    fn scaled(rect: Rect, scale: f32) -> Rect {
        Rect {
            x: rect.x * scale,
            y: rect.y * scale,
            width: rect.width * scale,
            height: rect.height * scale,
        }
    }

    /// Oracle primitive conversion. It mirrors only the documented scale-then-round geometry,
    /// never the row-run implementation being tested.
    fn shapes(commands: &[PaintCommand], scale: f32) -> Option<Vec<(Shape, Vec<Rect>)>> {
        let mut shapes = Vec::new();
        let mut clips = Vec::new();
        for command in commands {
            match command {
                PaintCommand::PushClip { rect } => clips.push(scaled(*rect, scale)),
                PaintCommand::PopClip => {
                    clips.pop();
                }
                PaintCommand::FillRect {
                    rect,
                    color,
                    radius,
                } => {
                    let device = scaled(*rect, scale);
                    let w = device.width.round().max(0.0) as u32;
                    let h = device.height.round().max(0.0) as u32;
                    if *color != Color::TRANSPARENT && w > 0 && h > 0 {
                        shapes.push((
                            Shape::Fill {
                                rect: device,
                                color: *color,
                                radius: clamp_radius(
                                    w,
                                    h,
                                    (*radius * scale).round().max(0.0) as u32,
                                ),
                            },
                            clips.clone(),
                        ));
                    }
                }
                PaintCommand::StrokeRect {
                    rect,
                    color,
                    width,
                    radius,
                } => {
                    let device = scaled(*rect, scale);
                    let w = device.width.round().max(0.0) as u32;
                    let h = device.height.round().max(0.0) as u32;
                    if *color != Color::TRANSPARENT && w > 0 && h > 0 {
                        let thickness = (*width * scale).round().clamp(1.0, 8.0) as u32;
                        let thickness = thickness.min(w / 2).min(h / 2).max(1);
                        shapes.push((
                            Shape::Stroke {
                                rect: device,
                                color: *color,
                                radius: clamp_radius(
                                    w,
                                    h,
                                    (*radius * scale).round().max(0.0) as u32,
                                ),
                                thickness,
                            },
                            clips.clone(),
                        ));
                    }
                }
                _ => return None,
            }
        }
        Some(shapes)
    }

    /// Analytic coverage of one sub-scanline: horizontal overlap of a quarter-circle-bounded
    /// rect with one device column. This is geometry maths, not a row-run or AA-primitive call.
    fn row_overlap(rect: Rect, radius: u32, px: i32, y: f32) -> f32 {
        let (y, top, bottom, px) = (
            f64::from(y),
            f64::from(rect.y),
            f64::from(rect.y + rect.height),
            f64::from(px),
        );
        if y < top || y >= bottom {
            return 0.0;
        }
        // Radius 1 is anti-aliased by the painter too (e95150469); only radius 0 is square.
        let (left, right) = if radius == 0 {
            (f64::from(rect.x), f64::from(rect.x + rect.width))
        } else {
            let r = f64::from(radius);
            let dist = (y - top).min(bottom - y);
            if dist >= r {
                (f64::from(rect.x), f64::from(rect.x + rect.width))
            } else {
                let dy = r - dist;
                let dx = (r * r - dy * dy).max(0.0).sqrt();
                let edge = r - dx;
                (
                    f64::from(rect.x) + edge,
                    f64::from(rect.x + rect.width) - edge,
                )
            }
        };
        (right.min(px + 1.0) - left.max(px)).clamp(0.0, 1.0) as f32
    }

    /// Four sub-scanlines with exact analytic x-overlap. Sub-pixel coverage values must match
    /// the painter's accumulation closely enough for u8 premultiplied rounding to agree; point
    /// sampling at pixel centres loses the thin outer corner columns the painter still paints.
    fn analytic_coverage(shape: Shape, px: i32, py: i32, clips: &[Rect]) -> f32 {
        let is_fill = matches!(shape, Shape::Fill { .. });
        let fill_clip = match shape {
            Shape::Fill { rect, .. } if !clips.is_empty() => stack_bounds(clips)
                .and_then(|bounds| intersect(rect, bounds))
                .map(|part| {
                    let left = part.x.round() as i32;
                    let top = part.y.round() as i32;
                    (
                        left,
                        top,
                        left + part.width.round() as i32,
                        top + part.height.round() as i32,
                    )
                }),
            Shape::Fill { .. } | Shape::Stroke { .. } => None,
        };
        let clip_ok = if is_fill {
            match fill_clip {
                Some((left, top, right, bottom)) => {
                    px >= left && px < right && py >= top && py < bottom
                }
                None => clips.is_empty(),
            }
        } else {
            clips.iter().all(|clip| {
                px >= clip.x.ceil() as i32
                    && px < (clip.x + clip.width).floor() as i32
                    && py >= clip.y.ceil() as i32
                    && py < (clip.y + clip.height).floor() as i32
            })
        };
        if !clip_ok {
            return 0.0;
        }
        let (rect, radius) = match shape {
            Shape::Fill { rect, radius, .. } | Shape::Stroke { rect, radius, .. } => (rect, radius),
        };
        let inner = match shape {
            Shape::Stroke {
                rect, thickness, ..
            } => {
                let t = thickness as f32;
                Some((
                    Rect {
                        x: rect.x + t,
                        y: rect.y + t,
                        width: (rect.width - 2.0 * t).max(0.0),
                        height: (rect.height - 2.0 * t).max(0.0),
                    },
                    radius.saturating_sub(thickness),
                ))
            }
            Shape::Fill { .. } => None,
        };
        let mut total = 0.0;
        for sy in 0..4u32 {
            let y = py as f32 + (sy as f32 + 0.5) / 4.0;
            let outer = row_overlap(rect, radius, px, y);
            let coverage = match inner {
                None => outer,
                Some((inner_rect, inner_radius)) => {
                    (outer - row_overlap(inner_rect, inner_radius, px, y)).clamp(0.0, 1.0)
                }
            };
            total += coverage;
        }
        (total / 4.0).min(1.0)
    }

    fn oracle_pixel(color: Color, coverage: f32) -> [u8; 4] {
        let a = (f32::from(color.a) * coverage).round() as u8;
        let premul = |value: u8| ((u32::from(value) * u32::from(a) + 127) / 255) as u8;
        [premul(color.r), premul(color.g), premul(color.b), a]
    }

    fn oracle_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
        let inv = 255u32 - u32::from(src[3]);
        let mut out = [0u8; 4];
        for index in 0..4 {
            out[index] =
                (u32::from(src[index]) + (u32::from(dst[index]) * inv + 127) / 255).min(255) as u8;
        }
        out
    }

    fn oracle_pixels(commands: &[PaintCommand], scale: f32, region: PixelRegion) -> Vec<[u8; 4]> {
        let shapes = shapes(commands, scale).expect("oracle supports the test commands");
        let mut pixels = vec![[0u8; 4]; region.area() as usize];
        for (shape, clips) in shapes {
            let (rect, color) = match shape {
                Shape::Fill { rect, color, .. } | Shape::Stroke { rect, color, .. } => {
                    (rect, color)
                }
            };
            let x0 = rect.x.round() as i32;
            let y0 = rect.y.round() as i32;
            let w = rect.width.round().max(0.0) as u32;
            let h = rect.height.round().max(0.0) as u32;
            for row in 0..h {
                for col in 0..w {
                    let px = x0 + col as i32;
                    let py = y0 + row as i32;
                    if px < region.x
                        || py < region.y
                        || px >= region.x + region.width as i32
                        || py >= region.y + region.height as i32
                    {
                        continue;
                    }
                    let coverage = analytic_coverage(shape, px, py, &clips);
                    if coverage <= 0.0 {
                        continue;
                    }
                    let index =
                        (py - region.y) as usize * region.width as usize + (px - region.x) as usize;
                    pixels[index] = oracle_over(pixels[index], oracle_pixel(color, coverage));
                }
            }
        }
        pixels
    }

    fn assert_exact(
        label: &str,
        old: Vec<PaintCommand>,
        new: Vec<PaintCommand>,
        scale: f32,
        region: PixelRegion,
        viewport: (u32, u32),
    ) -> Vec<PixelRegion> {
        let before = oracle_pixels(&old, scale, region);
        let after = oracle_pixels(&new, scale, region);
        let mut expected = HashSet::new();
        for (index, (a, b)) in before.iter().zip(&after).enumerate() {
            if a != b {
                expected.insert((
                    region.x + (index % region.width as usize) as i32,
                    region.y + (index / region.width as usize) as i32,
                ));
            }
        }
        let actual = stroke_coverage_xor(&old, &new, scale, region, viewport).expect(label);
        let mut seen = HashSet::new();
        for strip in &actual {
            for dy in 0..strip.height as i32 {
                for dx in 0..strip.width as i32 {
                    assert!(
                        seen.insert((strip.x + dx, strip.y + dy)),
                        "{label}: output strips must not overlap"
                    );
                }
            }
        }
        assert_eq!(
            seen, expected,
            "{label}: emitted pixels must equal the oracle exactly"
        );
        actual
    }

    #[test]
    fn xor_is_exact_for_horizontal_vertical_and_diagonal_change() {
        let color = Color::rgb(10, 20, 30);
        let base = Rect::new(20.0, 20.0, 30.0, 20.0);
        for (label, next) in [
            ("horizontal grow", Rect::new(20.0, 20.0, 40.0, 20.0)),
            ("horizontal shrink", Rect::new(20.0, 20.0, 18.0, 20.0)),
            ("vertical grow", Rect::new(20.0, 20.0, 30.0, 30.0)),
            ("vertical shrink", Rect::new(20.0, 20.0, 30.0, 12.0)),
            ("diagonal grow", Rect::new(25.0, 25.0, 40.0, 30.0)),
            ("diagonal shrink", Rect::new(24.0, 24.0, 20.0, 14.0)),
        ] {
            assert_exact(
                label,
                vec![fill(base, color, 0.0)],
                vec![fill(next, color, 0.0)],
                1.0,
                full_region(),
                VIEW,
            );
        }
    }

    #[test]
    fn xor_is_exact_for_toggles_and_identical_lists() {
        let rect = Rect::new(30.0, 30.0, 24.0, 18.0);
        let color = Color::rgb(40, 90, 130);
        let added = fill(rect, color, 0.0);
        assert_exact(
            "fill added",
            vec![],
            vec![added.clone()],
            1.0,
            full_region(),
            VIEW,
        );
        assert_exact(
            "fill removed",
            vec![added.clone()],
            vec![],
            1.0,
            full_region(),
            VIEW,
        );
        let ring = stroke(rect, color, 0.0, 3.0);
        assert_exact(
            "stroke added",
            vec![],
            vec![ring.clone()],
            1.0,
            full_region(),
            VIEW,
        );
        assert_exact(
            "stroke removed",
            vec![ring],
            vec![],
            1.0,
            full_region(),
            VIEW,
        );
        let pair = [added];
        assert_eq!(
            stroke_coverage_xor(&pair, &pair, 1.0, full_region(), VIEW),
            Some(Vec::new())
        );
    }

    #[test]
    fn xor_is_exact_for_thin_and_zero_width_strokes() {
        let rect = Rect::new(40.0, 40.0, 30.0, 24.0);
        let color = Color::rgb(200, 210, 220);
        for (label, old_width, new_width) in [
            ("zero width still paints one pixel", 0.0, 3.0),
            ("one to two pixels", 1.0, 2.0),
            ("far above half height clamps", 9.0, 4.0),
        ] {
            assert_exact(
                label,
                vec![stroke(rect, color, 0.0, old_width)],
                vec![stroke(rect, color, 0.0, new_width)],
                1.0,
                full_region(),
                VIEW,
            );
        }
    }

    #[test]
    fn xor_is_exact_for_radius_eight_corners() {
        let rect = Rect::new(30.0, 30.0, 40.0, 30.0);
        let color = Color::rgb(120, 140, 160);
        assert_exact(
            "rounded fill grow",
            vec![fill(rect, color, 8.0)],
            vec![fill(Rect::new(30.0, 30.0, 50.0, 30.0), color, 8.0)],
            1.0,
            full_region(),
            VIEW,
        );
        assert_exact(
            "rounded stroke grow",
            vec![stroke(rect, color, 8.0, 3.0)],
            vec![stroke(Rect::new(30.0, 30.0, 50.0, 30.0), color, 8.0, 3.0)],
            1.0,
            full_region(),
            VIEW,
        );
    }

    #[test]
    fn xor_is_exact_at_fractional_ui_scales() {
        let color = Color::rgb(90, 100, 110);
        for scale in [1.25, 1.5] {
            assert_exact(
                "fractional scale fill",
                vec![fill(Rect::new(20.0, 20.0, 16.0, 12.0), color, 0.0)],
                vec![fill(Rect::new(20.0, 20.0, 24.0, 12.0), color, 0.0)],
                scale,
                full_region(),
                VIEW,
            );
            assert_exact(
                "fractional scale stroke",
                vec![stroke(Rect::new(20.0, 20.0, 16.0, 12.0), color, 3.0, 2.0)],
                vec![stroke(Rect::new(24.0, 20.0, 16.0, 12.0), color, 3.0, 2.0)],
                scale,
                full_region(),
                VIEW,
            );
        }
    }

    #[test]
    fn xor_is_exact_under_a_scaled_clip_stack() {
        let color = Color::rgb(60, 70, 80);
        let push = PaintCommand::PushClip {
            rect: Rect::new(30.0, 30.0, 40.0, 20.0),
        };
        let cut = |rect| vec![push.clone(), fill(rect, color, 0.0), PaintCommand::PopClip];
        assert_exact(
            "shrink cut by push clip",
            cut(Rect::new(20.0, 20.0, 60.0, 40.0)),
            cut(Rect::new(20.0, 20.0, 45.0, 40.0)),
            1.0,
            full_region(),
            VIEW,
        );
        let clip = |rect| {
            vec![
                PaintCommand::PushClip { rect },
                fill(Rect::new(20.0, 20.0, 80.0, 40.0), color, 0.0),
                PaintCommand::PopClip,
            ]
        };
        assert_exact(
            "clip edge moved",
            clip(Rect::new(30.0, 30.0, 20.0, 20.0)),
            clip(Rect::new(40.0, 30.0, 20.0, 20.0)),
            1.0,
            full_region(),
            VIEW,
        );
    }

    #[test]
    fn xor_is_exact_for_fractional_fill_clip() {
        let color = Color::rgb(60, 70, 80);
        let fractional = |rect| {
            vec![
                PaintCommand::PushClip {
                    rect: Rect::new(10.2, 10.4, 20.3, 16.7),
                },
                fill(rect, color, 0.0),
                PaintCommand::PopClip,
            ]
        };
        assert_exact(
            "fractional clip fill shrinks past rounded edge",
            fractional(Rect::new(10.0, 10.0, 30.0, 28.0)),
            fractional(Rect::new(11.0, 10.0, 30.0, 28.0)),
            1.0,
            full_region(),
            VIEW,
        );
    }

    #[test]
    fn xor_is_exact_for_translucent_fill_stroke_and_recolour() {
        let fill_color = Color {
            r: 200,
            g: 80,
            b: 60,
            a: 128,
        };
        let stroke_color = Color {
            r: 255,
            g: 255,
            b: 255,
            a: 200,
        };
        let rect = Rect::new(30.0, 30.0, 40.0, 24.0);
        assert_exact(
            "translucent stroke grow over translucent fill",
            vec![
                fill(rect, fill_color, 4.0),
                stroke(rect, stroke_color, 4.0, 3.0),
            ],
            vec![
                fill(rect, fill_color, 4.0),
                stroke(Rect::new(30.0, 30.0, 48.0, 24.0), stroke_color, 4.0, 3.0),
            ],
            1.0,
            full_region(),
            VIEW,
        );
        let recolour = Color {
            r: 200,
            g: 80,
            b: 61,
            a: 128,
        };
        assert_exact(
            "translucent recolour",
            vec![fill(rect, fill_color, 4.0)],
            vec![fill(rect, recolour, 4.0)],
            1.0,
            full_region(),
            VIEW,
        );
    }

    #[test]
    fn redraw_counters_track_the_exact_xor_area() {
        let region = PixelRegion {
            x: 20,
            y: 20,
            width: 20,
            height: 10,
        };
        let rect = Rect::new(20.0, 20.0, 20.0, 10.0);
        let strips = assert_exact(
            "counter region",
            vec![],
            vec![fill(rect, Color::rgb(10, 20, 30), 0.0)],
            1.0,
            region,
            VIEW,
        );
        let area: u64 = strips.iter().map(|strip| strip.area()).sum();
        assert_eq!(area, 200);
        let mut counters = RedrawCounters::default();
        counters.record(RedrawPlan::Region(region), VIEW, 1, false);
        assert_eq!(counters.clip_area_px, area);
        assert_eq!(counters.copy_area_px, area);
        assert!(area * 100 < u64::from(VIEW.0) * u64::from(VIEW.1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(damage: SurfaceDamage) -> PlanInput {
        PlanInput {
            damage,
            viewport: (1920, 1080),
            fingerprint_unchanged: true,
            backdrop_refresh_needed: false,
            full_latched: false,
            backbuffer_valid: true,
        }
    }

    #[test]
    fn one_cell_region_plans_region_and_touches_far_fewer_pixels() {
        let cell = Rect::new(100.4, 200.2, 9.0, 18.0);
        let RedrawPlan::Region(region) = plan_redraw(input(SurfaceDamage::Region(cell))) else {
            panic!("one-cell damage must plan a region repaint");
        };
        assert_eq!(
            region,
            PixelRegion {
                x: 100,
                y: 200,
                width: 10,
                height: 19
            }
        );
        let mut full = RedrawCounters::default();
        let mut partial = RedrawCounters::default();
        full.record(RedrawPlan::Full, (1920, 1080), 500, false);
        partial.record(RedrawPlan::Region(region), (1920, 1080), 3, false);
        assert_eq!(full.clip_area_px, 1920 * 1080);
        assert_eq!(partial.clip_area_px, 190);
        assert!(partial.clip_area_px * 1000 < full.clip_area_px);
        assert_eq!(partial.copy_area_px, partial.clip_area_px);
    }

    #[test]
    fn any_staleness_condition_forces_full() {
        let damage = SurfaceDamage::Region(Rect::new(0.0, 0.0, 10.0, 10.0));
        let stale = [
            PlanInput {
                fingerprint_unchanged: false,
                ..input(damage)
            },
            PlanInput {
                backdrop_refresh_needed: true,
                ..input(damage)
            },
            PlanInput {
                full_latched: true,
                ..input(damage)
            },
            PlanInput {
                backbuffer_valid: false,
                ..input(damage)
            },
        ];
        for case in stale {
            assert_eq!(plan_redraw(case), RedrawPlan::Full, "{case:?}");
        }
    }

    #[test]
    fn non_region_damage_is_full() {
        assert_eq!(plan_redraw(input(SurfaceDamage::Full)), RedrawPlan::Full);
        assert_eq!(plan_redraw(input(SurfaceDamage::None)), RedrawPlan::Full);
    }

    #[test]
    fn offscreen_and_negative_regions_clip_to_viewport() {
        let offscreen = Rect::new(-50.0, -20.0, 30.0, 40.0);
        assert_eq!(pixel_region(offscreen, (1920, 1080)), None);
        let straddle = Rect::new(-5.5, 1070.0, 20.0, 20.0);
        assert_eq!(
            pixel_region(straddle, (1920, 1080)),
            Some(PixelRegion {
                x: 0,
                y: 1070,
                width: 15,
                height: 10
            })
        );
    }

    /// The desktop opts into region paint because its full-screen wallpaper is what made a moving
    /// selection marquee repaint every pixel; other surfaces keep the opt-in that protects them.
    #[test]
    fn translucent_gate_admits_desktop_without_window_backdrop() {
        assert!(
            region_translucent(false, false, false, false),
            "no backdrop: desktop marquee"
        );
        assert!(
            region_translucent(true, true, false, false),
            "unchanged window backdrop"
        );
        assert!(
            !region_translucent(true, false, false, false),
            "changed backdrop samples outside"
        );
        assert!(
            !region_translucent(false, false, true, false),
            "changed surface backdrop"
        );
        assert!(
            region_translucent(false, false, true, true),
            "unchanged surface backdrop: region restores it per rect"
        );
    }

    #[test]
    fn region_paint_defaults_follow_the_desktop_role_and_the_env_override() {
        assert!(region_paint_enabled(true, None), "desktop repaints locally");
        assert!(
            !region_paint_enabled(false, None),
            "other windows stay on Full"
        );
        assert!(region_paint_enabled(false, Some("1")));
        assert!(!region_paint_enabled(true, Some("0")), "the override wins");
    }

    /// An opaque square icon at `(x, y)` with side `size`, as the dock lays out one slot.
    fn dock_rect_command(x: f32, y: f32, size: f32) -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect::new(x, y, size, size),
            color: Color::rgb(200, 120, 40),
            radius: 0.0,
        }
    }

    #[test]
    fn region_paint_role_default_covers_dock_and_menus_but_not_normal_windows() {
        use crate::config::X11WindowRole as R;
        assert!(region_paint_role_default(R::Desktop));
        assert!(region_paint_role_default(R::PopupMenu));
        assert!(region_paint_role_default(R::DropdownMenu));
        assert!(
            region_paint_role_default(R::Dock),
            "dock hover repaints two icon rects"
        );
        assert!(!region_paint_role_default(R::Normal));
        assert!(!region_paint_role_default(R::Overlay));
    }

    #[test]
    fn dock_hover_scale_write_plans_region_when_the_command_diff_is_local() {
        // Dock hover: the paint revision moved (stale), so interaction_only is false. The region
        // path must still be chosen from the command diff alone, with the same gates as a menu.
        let old = vec![
            dock_rect_command(0.0, 0.0, 32.0),
            dock_rect_command(40.0, 0.0, 32.0),
        ];
        let mut new = old.clone();
        new[1] = dock_rect_command(40.0, -2.0, 36.0);
        let input = RegionInput {
            old: Some(old.as_slice()),
            new: &new,
            scale: 1.0,
            viewport: (200, 64),
            enabled: region_paint_role_default(crate::config::X11WindowRole::Dock),
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent: true,
            interaction_only: false,
            full_latched: false,
            cache_valid: false,
            base_valid: true,
        };
        assert!(
            matches!(plan_region_paint(input), RedrawPlan::Region(_)),
            "a local dock icon change repaints a region"
        );
    }

    #[test]
    fn dock_region_falls_back_to_full_on_backdrop_resize_and_first_frame() {
        let old = vec![
            dock_rect_command(0.0, 0.0, 32.0),
            dock_rect_command(40.0, 0.0, 32.0),
        ];
        let mut new = old.clone();
        new[1] = dock_rect_command(40.0, -2.0, 36.0);
        let base = RegionInput {
            old: Some(old.as_slice()),
            new: &new,
            scale: 1.0,
            viewport: (200, 64),
            enabled: true,
            viewport_unchanged: true,
            backdrops: false,
            surface_backdrop_unchanged: true,
            translucent: true,
            interaction_only: false,
            full_latched: false,
            cache_valid: false,
            base_valid: true,
        };
        assert!(matches!(plan_region_paint(base), RedrawPlan::Region(_)));
        assert_eq!(
            plan_region_paint(RegionInput {
                backdrops: true,
                ..base
            }),
            RedrawPlan::Full,
            "a window backdrop or clip stack samples beyond the region"
        );
        assert_eq!(
            plan_region_paint(RegionInput {
                viewport_unchanged: false,
                ..base
            }),
            RedrawPlan::Full,
            "resize or scale change"
        );
        assert_eq!(
            plan_region_paint(RegionInput { old: None, ..base }),
            RedrawPlan::Full,
            "first frame has no previous commands"
        );
        assert_eq!(
            plan_region_paint(RegionInput {
                base_valid: false,
                ..base
            }),
            RedrawPlan::Full,
            "invalid planning base"
        );
    }
}

#[cfg(test)]
mod tile_damage_tests {
    use super::*;
    use flamewm_render_core::Color;

    const VIEW: (u32, u32) = (1920, 1080);

    fn tile(x: f32, y: f32, alpha: u8) -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect {
                x,
                y,
                width: 100.0,
                height: 100.0,
            },
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: alpha,
            },
            radius: 0.0,
        }
    }

    #[test]
    fn changed_tile_union_is_its_command_bounds_without_margin() {
        let old = [
            tile(0.0, 0.0, 255),
            tile(500.0, 0.0, 255),
            tile(1000.0, 500.0, 255),
        ];
        let new = [
            tile(0.0, 0.0, 255),
            tile(500.0, 0.0, 128),
            tile(1000.0, 500.0, 255),
        ];
        // `command_bounds` of the 100x100 tile at x=500 is {498,0,104,102}; no extra margin.
        assert_eq!(
            plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
            TileDamage::Strips(vec![PixelRegion {
                x: 498,
                y: 0,
                width: 104,
                height: 102,
            }])
        );
    }

    #[test]
    fn two_distant_tiles_give_two_strips_not_the_bounding_box() {
        let old = [tile(0.0, 0.0, 255), tile(1000.0, 500.0, 255)];
        let new = [tile(0.0, 0.0, 128), tile(1000.0, 500.0, 128)];
        let TileDamage::Strips(strips) =
            plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT)
        else {
            panic!("two small tiles must plan strips");
        };
        assert_eq!(strips.len(), 2);
        let area: u64 = strips.iter().map(|s| s.area()).sum();
        assert!(area * 100 < 1920 * 1080 * 5);
    }

    #[test]
    fn empty_change_plans_empty() {
        let list = [tile(0.0, 0.0, 255), tile(500.0, 0.0, 255)];
        assert_eq!(changed_tile_strips(&list, &list, VIEW), Some(Vec::new()));
        assert_eq!(
            plan_tile_damage(&list, &list, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
            TileDamage::Empty
        );
    }

    #[test]
    fn overlapping_changed_tiles_split_into_disjoint_strips() {
        // Tile at x=0 bounds {0,0,102,102}; tile at x=50 bounds {48,0,104,102}. The union is exact:
        // the first rect plus the part of the second to its right, {102,0,50,102}. No bounding box.
        let old = [tile(0.0, 0.0, 255), tile(50.0, 0.0, 255)];
        let new = [tile(0.0, 0.0, 128), tile(50.0, 0.0, 128)];
        assert_eq!(
            plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
            TileDamage::Strips(vec![
                PixelRegion {
                    x: 0,
                    y: 0,
                    width: 102,
                    height: 102,
                },
                PixelRegion {
                    x: 102,
                    y: 0,
                    width: 50,
                    height: 102,
                },
            ])
        );
    }

    #[test]
    fn disjoint_union_covers_exactly_the_union() {
        let a = PixelRegion {
            x: 0,
            y: 0,
            width: 10,
            height: 10,
        };
        let b = PixelRegion {
            x: 5,
            y: 5,
            width: 10,
            height: 10,
        };
        let out = disjoint_union(vec![a, b]);
        // Inclusion-exclusion: 100 + 100 - 25 = 175, and no two pieces overlap.
        assert_eq!(out.iter().map(|r| r.area()).sum::<u64>(), 175);
        for (i, p) in out.iter().enumerate() {
            for q in &out[i + 1..] {
                assert!(!p.intersects(*q));
            }
        }
        // A corner touch is not an overlap and keeps both pieces as they are.
        let c = PixelRegion {
            x: 10,
            y: 10,
            width: 5,
            height: 5,
        };
        assert_eq!(disjoint_union(vec![a, c]).len(), 2);
    }

    #[test]
    fn strips_above_percent_of_viewport_fall_back_to_full() {
        // Small viewport: the clipped tile bounds {0,0,102,100} are 10200 of 20000 px (51%).
        let small = (200, 100);
        let old = [tile(0.0, 0.0, 255)];
        let new = [tile(0.0, 0.0, 128)];
        assert_eq!(
            plan_tile_damage(&old, &new, small, false, 50),
            TileDamage::Full
        );
        assert!(matches!(
            plan_tile_damage(&old, &new, small, false, 100),
            TileDamage::Strips(_)
        ));
    }

    #[test]
    fn backdrop_refresh_forces_full() {
        let old = [tile(0.0, 0.0, 255)];
        let new = [tile(0.0, 0.0, 128)];
        assert_eq!(
            plan_tile_damage(&old, &new, VIEW, true, TILE_DAMAGE_MAX_PERCENT),
            TileDamage::Full
        );
    }

    #[test]
    fn changed_clip_command_forces_full() {
        let clip = PaintCommand::PushClip {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 50.0,
                height: 50.0,
            },
        };
        let old = [tile(0.0, 0.0, 255), clip, tile(500.0, 0.0, 255)];
        let new = [tile(0.0, 0.0, 255), tile(500.0, 0.0, 255)];
        assert_eq!(changed_tile_strips(&old, &new, VIEW), None);
        assert_eq!(
            plan_tile_damage(&old, &new, VIEW, false, TILE_DAMAGE_MAX_PERCENT),
            TileDamage::Full
        );
    }

    #[test]
    fn moved_unchanged_tile_is_matched_not_repainted() {
        // Swapping two tiles leaves one of them in the common subsequence; only the other side
        // of the swap is unmatched on each list.
        let old = [
            tile(0.0, 0.0, 255),
            tile(1000.0, 500.0, 255),
            tile(500.0, 0.0, 255),
        ];
        let new = [
            tile(0.0, 0.0, 255),
            tile(500.0, 0.0, 255),
            tile(1000.0, 500.0, 255),
        ];
        let (old_flags, new_flags) = unmatched_command_flags(&old, &new).expect("small lists");
        assert_eq!(old_flags.iter().filter(|f| **f).count(), 1);
        assert_eq!(new_flags.iter().filter(|f| **f).count(), 1);
    }

    #[test]
    fn tile_damage_flag_needs_region_and_explicit_one() {
        assert!(tile_damage_enabled(true, Some("1")));
        assert!(!tile_damage_enabled(true, None));
        assert!(!tile_damage_enabled(true, Some("0")));
        assert!(!tile_damage_enabled(false, Some("1")));
    }
}

#[cfg(test)]
mod tile_strip_wiring_tests {
    use super::*;
    use flamewm_render_core::Color;

    const VIEW: (u32, u32) = (200, 100);

    fn fill(x: f32, y: f32, w: f32, h: f32, a: u8) -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect {
                x,
                y,
                width: w,
                height: h,
            },
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a,
            },
            radius: 0.0,
        }
    }

    #[test]
    fn tile_strips_off_by_default_and_never_without_flag() {
        let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
        let new = vec![
            fill(0.0, 0.0, 20.0, 20.0, 255),
            fill(150.0, 70.0, 20.0, 20.0, 255),
        ];
        assert_eq!(
            tile_damage_strips(false, Some(&old[..]), &new, VIEW, true, &[]),
            None
        );
        assert_eq!(tile_damage_strips(true, None, &new, VIEW, true, &[]), None);
    }

    #[test]
    fn tile_strips_cover_the_changed_tile_not_the_far_corner() {
        // A toggled tile at the far corner; the region must not claim the untouched origin.
        let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
        let new = vec![
            fill(0.0, 0.0, 20.0, 20.0, 255),
            fill(150.0, 70.0, 20.0, 20.0, 255),
        ];
        let strips = tile_damage_strips(true, Some(&old[..]), &new, VIEW, true, &[])
            .expect("exact tile strips");
        assert!(strips.iter().any(|s| s.x <= 150
            && s.x + s.width as i32 >= 170
            && s.y <= 70
            && s.y + s.height as i32 >= 90));
        assert!(!strips.iter().any(|s| s.x <= 0
            && s.y <= 0
            && s.x + s.width as i32 > 0
            && s.y + s.height as i32 > 0));
    }

    #[test]
    fn tile_strips_refuse_unsupported_or_translucent_without_stable_backdrop() {
        let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
        let new = vec![
            fill(0.0, 0.0, 20.0, 20.0, 255),
            fill(150.0, 70.0, 20.0, 20.0, 128),
        ];
        // Translucent fill with no stable backdrop: keep the caller's strips.
        assert_eq!(
            tile_damage_strips(true, Some(&old[..]), &new, VIEW, false, &[]),
            None
        );
        // Clip push in the changed range: not expressible as tiles.
        let clipped = vec![
            fill(0.0, 0.0, 20.0, 20.0, 255),
            PaintCommand::PushClip {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
            },
        ];
        assert_eq!(
            tile_damage_strips(true, Some(&old[..]), &clipped, VIEW, true, &[]),
            None
        );
    }

    #[test]
    fn tile_strips_fall_back_when_union_exceeds_share_cap() {
        let full = fill(0.0, 0.0, 200.0, 100.0, 255);
        let old = [full.clone()];
        let new = vec![full.clone(), full];
        assert_eq!(
            tile_damage_strips(true, Some(&old[..]), &new, VIEW, true, &[]),
            None
        );
    }

    #[test]
    fn tile_strips_keep_stroke_strips_merged_without_overlap() {
        let old = [fill(0.0, 0.0, 20.0, 20.0, 255)];
        let new = vec![
            fill(0.0, 0.0, 20.0, 20.0, 255),
            fill(150.0, 70.0, 20.0, 20.0, 255),
        ];
        let stroke = [PixelRegion {
            x: 2,
            y: 2,
            width: 4,
            height: 4,
        }];
        let strips = tile_damage_strips(true, Some(&old[..]), &new, VIEW, true, &stroke)
            .expect("tile strips");
        assert!(
            strips
                .iter()
                .any(|s| s.x <= 2 && s.y <= 2 && s.x + s.width as i32 >= 6)
        );
        for (i, a) in strips.iter().enumerate() {
            for b in &strips[i + 1..] {
                assert!(!a.intersects(*b), "strips must be disjoint");
            }
        }
    }

    fn covers(strips: &[PixelRegion], x: i32, y: i32) -> bool {
        strips
            .iter()
            .any(|s| x >= s.x && y >= s.y && x < s.x + s.width as i32 && y < s.y + s.height as i32)
    }

    #[test]
    fn marquee_outline_move_damages_its_edges_not_the_interior() {
        // A 100x80 outline moved 10 px right. Only the four edges of each outline change; the
        // interior point (150,140) is painted identically in both frames and must stay undamaged.
        const BIG: (u32, u32) = (400, 300);
        let outline = |dx: f32| {
            vec![
                fill(100.0 + dx, 100.0, 100.0, 1.0, 255),
                fill(100.0 + dx, 179.0, 100.0, 1.0, 255),
                fill(100.0 + dx, 100.0, 1.0, 80.0, 255),
                fill(199.0 + dx, 100.0, 1.0, 80.0, 255),
            ]
        };
        let (old, new) = (outline(0.0), outline(10.0));
        let strips = tile_damage_strips(true, Some(&old[..]), &new, BIG, true, &[])
            .expect("marquee move is expressible as tiles");
        assert!(!covers(&strips, 150, 140), "interior must not be damaged");
        let area: u64 = strips.iter().map(|s| s.area()).sum();
        let box_area = 115u64 * 85;
        assert!(
            area * 2 < box_area,
            "edges only: {area} px against a {box_area} px box"
        );
        for (i, a) in strips.iter().enumerate() {
            for b in &strips[i + 1..] {
                assert!(!a.intersects(*b), "strips must be disjoint");
            }
        }
    }

    #[test]
    fn exact_strips_paint_as_they_are_below_the_gate() {
        let region = PixelRegion {
            x: 0,
            y: 0,
            width: 200,
            height: 100,
        };
        let strips = vec![
            PixelRegion {
                x: 10,
                y: 10,
                width: 8,
                height: 8,
            },
            PixelRegion {
                x: 150,
                y: 70,
                width: 8,
                height: 8,
            },
        ];
        assert_eq!(
            plan_exact_strip_paint(
                region,
                strips.clone(),
                VIEW,
                DamageBuffer::Valid { age_frames: 0 },
                0,
                false,
                false,
            ),
            DamagePaintPlan::Regions(strips)
        );
    }

    #[test]
    fn exact_strips_over_half_the_viewport_go_full_and_stale_bases_defer() {
        let region = PixelRegion {
            x: 0,
            y: 0,
            width: 200,
            height: 100,
        };
        let big = vec![PixelRegion {
            x: 0,
            y: 0,
            width: 200,
            height: 60,
        }];
        assert_eq!(
            plan_exact_strip_paint(
                region,
                big.clone(),
                VIEW,
                DamageBuffer::Valid { age_frames: 0 },
                0,
                false,
                false
            ),
            DamagePaintPlan::Full
        );
        // A final frame or an invalid base is handled by the cost model, which chooses Full.
        let small = vec![PixelRegion {
            x: 10,
            y: 10,
            width: 8,
            height: 8,
        }];
        assert_eq!(
            plan_exact_strip_paint(
                region,
                small.clone(),
                VIEW,
                DamageBuffer::Invalid,
                0,
                false,
                false
            ),
            DamagePaintPlan::Full
        );
        assert_eq!(
            plan_exact_strip_paint(
                region,
                small,
                VIEW,
                DamageBuffer::Valid { age_frames: 0 },
                0,
                false,
                true
            ),
            DamagePaintPlan::Full
        );
    }
}

#[cfg(test)]
mod node_backdrop_replay_tests {
    use super::*;
    use flamewm_render_core::{Color, Rect};

    fn glass() -> PaintCommand {
        PaintCommand::NodeBackdrop {
            rect: Rect {
                x: 10.0,
                y: 10.0,
                width: 100.0,
                height: 40.0,
            },
            radius: 0.0,
            blur_percent: 20,
            opacity: 200,
            node: 7,
        }
    }

    fn fill(x: f32) -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect {
                x,
                y: 0.0,
                width: 4.0,
                height: 4.0,
            },
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
            radius: 0.0,
        }
    }

    /// The glass's clipped capture rect is its region bound.
    #[test]
    fn glass_bounds_are_its_clipped_capture_rect() {
        assert_eq!(
            command_bounds_at(&glass(), (200, 100), 1.0),
            Some(PixelRegion {
                x: 10,
                y: 10,
                width: 100,
                height: 40,
            })
        );
    }

    fn fill_at(x: f32, y: f32) -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect {
                x,
                y,
                width: 4.0,
                height: 4.0,
            },
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
            radius: 0.0,
        }
    }

    const VIEW: (u32, u32) = (200, 100);

    /// A change after the glass is replayable. A change before it is refused only when its pixels
    /// reach the glass clip (10..110 x 10..50): that is what the cached blur samples.
    #[test]
    fn replay_refuses_only_changes_that_reach_the_glass_clip() {
        let old = vec![fill(0.0), glass(), fill(20.0)];
        let mut after = old.clone();
        after[2] = fill(40.0);
        assert!(node_backdrops_replayable(&old, &after, true, VIEW, 1.0));
        assert!(!node_backdrops_replayable(&old, &after, false, VIEW, 1.0));

        // Disjoint from the glass clip (y 0..4 is above it): the blur samples unchanged pixels.
        let mut below = old.clone();
        below[0] = fill(1.0);
        assert!(node_backdrops_replayable(&old, &below, true, VIEW, 1.0));

        // Overlapping the glass clip: the blur would sample changed pixels.
        let mut over = old.clone();
        over[0] = fill_at(12.0, 12.0);
        assert!(!node_backdrops_replayable(&old, &over, true, VIEW, 1.0));

        // A glass whose geometry changed has a new blur: never replayed.
        let mut resized = old.clone();
        if let PaintCommand::NodeBackdrop { rect, .. } = &mut resized[1] {
            rect.width = 60.0;
        }
        assert!(!node_backdrops_replayable(&old, &resized, true, VIEW, 1.0));

        let mut inserted = old.clone();
        inserted.insert(1, fill(3.0));
        assert!(!node_backdrops_replayable(&old, &inserted, true, VIEW, 1.0));
    }

    /// A change disjoint from the glass clip still refuses the replay when an unchanged command painted
    /// over it reaches the glass: that command's pixels now differ, and the glass samples them.
    #[test]
    fn unchanged_command_over_changed_pixels_propagates_to_the_glass() {
        let block = |x: f32, y: f32, w: f32, h: f32| PaintCommand::FillRect {
            rect: Rect {
                x,
                y,
                width: w,
                height: h,
            },
            color: Color {
                r: 1,
                g: 2,
                b: 3,
                a: 255,
            },
            radius: 0.0,
        };
        // Index 0 changes at the top-left corner, far from the glass clip (10..110 x 10..50).
        // Index 1 is unchanged but spans from that corner into the glass clip, so it paints
        // changed pixels there. Index 2 is the glass.
        let old = vec![
            block(0.0, 0.0, 4.0, 4.0),
            block(2.0, 2.0, 40.0, 40.0),
            glass(),
        ];
        let mut new = old.clone();
        new[0] = block(0.0, 0.0, 4.0, 5.0);
        assert!(!node_backdrops_replayable(&old, &new, true, VIEW, 1.0));

        // Without the spanning command the same change stays disjoint and replays.
        let old = vec![block(0.0, 0.0, 4.0, 4.0), glass()];
        let mut new = old.clone();
        new[0] = block(0.0, 0.0, 4.0, 5.0);
        assert!(node_backdrops_replayable(&old, &new, true, VIEW, 1.0));
    }

    /// Lists without a node backdrop never need the cached blur.
    #[test]
    fn lists_without_glass_are_always_replayable() {
        assert!(node_backdrops_replayable(
            &[fill(0.0)],
            &[fill(1.0)],
            false,
            VIEW,
            1.0
        ));
    }

    /// A full paint's proof has no interaction gate: an identical list and a change clear of the
    /// glass keep the blur, while a changed glass or a change over the glass clip do not.
    #[test]
    fn full_paint_proof_skips_capture_only_when_the_glass_sees_no_change() {
        let old = vec![fill(0.0), glass(), fill(20.0)];
        assert!(node_backdrops_proven(&old, &old, VIEW, 1.0));

        let mut below = old.clone();
        below[0] = fill(1.0);
        assert!(node_backdrops_proven(&old, &below, VIEW, 1.0));

        let mut over = old.clone();
        over[0] = fill_at(12.0, 12.0);
        assert!(!node_backdrops_proven(&old, &over, VIEW, 1.0));

        let mut resized = old.clone();
        if let PaintCommand::NodeBackdrop { rect, .. } = &mut resized[1] {
            rect.width = 60.0;
        }
        assert!(!node_backdrops_proven(&old, &resized, VIEW, 1.0));
    }
}

#[cfg(test)]
mod visible_extent_tests {
    use super::*;

    #[test]
    fn huge_rect_clips_to_region_and_clip_box() {
        let region = PixelRegion {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        let ((rows_lo, rows_hi), (cols_lo, cols_hi)) =
            visible_extent((0, 0, u32::MAX, u32::MAX), region, None);
        assert_eq!((rows_lo, rows_hi), (20, 60));
        assert_eq!((cols_lo, cols_hi), (10, 40));
        let clip = Some((15, 0, 25, 30));
        let ((rows_lo, rows_hi), (cols_lo, cols_hi)) =
            visible_extent((0, 0, 100, 100), region, clip);
        assert_eq!((rows_lo, rows_hi), (20, 30));
        assert_eq!((cols_lo, cols_hi), (15, 25));
        let ((lo, hi), _) = visible_extent((1000, 1000, 5, 5), region, None);
        assert!(lo >= hi);
    }
}

#[cfg(test)]
mod expose_plan_tests {
    use super::*;

    const VIEW: (u32, u32) = (100, 80);

    fn expose(x: f32, y: f32, width: f32, height: f32) -> SurfaceDamage {
        SurfaceDamage::Region(Rect::new(x, y, width, height))
    }

    fn region(x: i32, y: i32, width: u32, height: u32) -> PixelRegion {
        PixelRegion {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn exact_expose_paints_only_its_rects_for_any_surface() {
        // `scene_identical && base_valid`: a menu uncovered an ordinary window. The surface's
        // document-driven region opt-in is irrelevant here, so the exact rect must survive.
        assert_eq!(
            plan_expose_paint(expose(10.0, 5.0, 20.0, 10.0), VIEW, true, false, true),
            ExposePlan::Regions(vec![region(10, 5, 20, 10)])
        );
    }

    #[test]
    fn expose_keeps_the_full_fallback_for_anything_not_provably_exact() {
        // Nothing latched: the damage plan decides.
        assert_eq!(
            plan_expose_paint(SurfaceDamage::None, VIEW, true, false, true),
            ExposePlan::Absent
        );
        // A Full latch has no exact rects.
        assert_eq!(
            plan_expose_paint(SurfaceDamage::Full, VIEW, true, false, true),
            ExposePlan::Full
        );
        // Planning base invalid: a region replay could leave stale pixels outside it.
        assert_eq!(
            plan_expose_paint(expose(0.0, 0.0, 10.0, 10.0), VIEW, false, false, true),
            ExposePlan::Full
        );
        // A Full repaint is latched.
        assert_eq!(
            plan_expose_paint(expose(0.0, 0.0, 10.0, 10.0), VIEW, true, true, true),
            ExposePlan::Full
        );
        // Cache miss: the rebuilt scene may differ from the backbuffer.
        assert_eq!(
            plan_expose_paint(expose(0.0, 0.0, 10.0, 10.0), VIEW, true, false, false),
            ExposePlan::Full
        );
        // Clipped away entirely: nothing to paint.
        assert_eq!(
            plan_expose_paint(expose(500.0, 500.0, 10.0, 10.0), VIEW, true, false, true),
            ExposePlan::Absent
        );
    }
}
