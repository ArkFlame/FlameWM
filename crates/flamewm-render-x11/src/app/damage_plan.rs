//! Redraw planning for the X11 scene: a pure decision between a full repaint, a
//! region-clipped repaint, and skipping an unchanged scene, plus the counters that measure
//! either path.
//!
//! The live path is `Full`, plus `Skip` when an input-only redraw rebuilds an identical command
//! list. The incremental region path is **opt-in** (`FLAMEWM_RENDER_REGION=1`) and off by default:
//! Xft has no XRender clip, so region text is cropped by hand, and a stale region leaves partial
//! windows and leftover overlays. Turning it on by default regressed terminal updates.

#[cfg(test)]
use flamewm_render_core::SurfaceDamage;
use flamewm_render_core::{
    DamageBuffer, DamageCostInput, DamageStrategy, PaintCommand, Rect, choose_damage_strategy,
};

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
        self.x < other.x + other.width as i32
            && other.x < self.x + self.width as i32
            && self.y < other.y + other.height as i32
            && other.y < self.y + self.height as i32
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
}

impl RedrawCounters {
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

/// Conservative device pixels a supported command may write.
pub(crate) fn command_bounds(command: &PaintCommand, viewport: (u32, u32)) -> Option<PixelRegion> {
    if let PaintCommand::PushClip { rect } = command {
        return pixel_region(*rect, viewport);
    }
    if let PaintCommand::Text { x, y, size, .. } = command {
        // Glyph ink lies between the ascent (about `size` above the baseline) and the descent;
        // a run may extend to the window's right edge, so the bound spans the whole row.
        let rect = Rect {
            x: x - size,
            y: y - size,
            width: viewport.0 as f32 + size,
            height: 3.0 * size,
        };
        return pixel_region(rect, viewport);
    }
    if let PaintCommand::Image { rect, .. } = command {
        // Device pixels are the logical rect at scale 1 (region paint requires it); one pixel
        // of padding covers the edge rounding.
        let r = *rect;
        return pixel_region(
            Rect {
                x: r.x - 1.0,
                y: r.y - 1.0,
                width: r.width + 2.0,
                height: r.height + 2.0,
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
        // Mirrors `paint_text_shadow`: the coverage mask extends `pad` beyond the glyph box on
        // every side, plus a few pixels of slack for the glyph origin rounding.
        let (x, y, size) = (*x, *y, *size);
        let pad = (blur_radius.clamp(0.0, 8.0) * 3.0).ceil() + 8.0;
        let rect = Rect {
            x: x - size - pad,
            y: y - size - pad,
            width: viewport.0 as f32 + size + 2.0 * pad,
            height: 4.0 * size + 2.0 * pad,
        };
        return pixel_region(rect, viewport);
    }
    let (rect, reach) = supported_bounds(command)?;
    let pad = reach.ceil() + 2.0;
    let grown = Rect {
        x: rect.x - pad,
        y: rect.y - pad,
        width: rect.width + 2.0 * pad,
        height: rect.height + 2.0 * pad,
    };
    pixel_region(grown, viewport)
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
        || no_pixel_command(command)
}

/// Whether every command in `commands` is region-safe (see [`region_eligible`]).
pub(crate) fn region_supported_all(commands: &[PaintCommand], translucent: bool) -> bool {
    commands
        .iter()
        .all(|command| region_supported(command, translucent))
}

/// True when every command is an unscaled rect fill or stroke, a text run, an image, a text shadow,
/// or a clip push or pop. Node backdrops stay on the Full path. Translucent fills, translucent
/// text, images and text shadows need `translucent` (a stable backdrop).
pub(crate) fn region_eligible(commands: &[PaintCommand], scale: f32, translucent: bool) -> bool {
    scale == 1.0 && !commands.is_empty() && region_supported_all(commands, translucent)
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
    /// The window backdrop is unchanged since the backbuffer was painted, so translucent fills
    /// may take the region path over it.
    pub(crate) translucent: bool,
    /// Input alone asked for this redraw: no document damage, no revision change. Only then may an
    /// unchanged command list be skipped instead of repainted.
    pub(crate) interaction_only: bool,
    /// A Full repaint was latched for this redraw.
    pub(crate) full_latched: bool,
    /// The backbuffer holds the last fully presented frame.
    pub(crate) base_valid: bool,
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
    // reproduce the same pixels. This is only safe when interaction was the sole reason for the
    // redraw: if the document changed or damage was latched, an identical command list is not proof
    // that the pixels are current (a retained asset can change without its command fields changing).
    // Compare once up front: `diff_region` walks the same pair list, so an identical list would
    // otherwise be compared twice.
    if old == input.new {
        if input.interaction_only {
            if plan_debug_enabled() {
                eprintln!("FLAMEWM_PLAN skip reason=identical_commands");
            }
            return RedrawPlan::Skip;
        }
        return full("no_local_diff");
    }
    let Some(region) = diff_region_any(old, input.new, input.viewport) else {
        // `None` means no command changed bounds or an unsupported command appeared.
        // Only equal lists may skip.
        return full("no_local_diff");
    };
    // Region painting is opt-in; the live default is a Full repaint of a real diff.
    if !input.enabled {
        return full("region_disabled");
    }
    if !region_eligible(input.new, input.scale, input.translucent) {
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
    if !region_supported_all(old, input.translucent) {
        return full("old_commands_ineligible");
    }
    let viewport_area = u64::from(input.viewport.0) * u64::from(input.viewport.1);
    if region.area() * 2 > viewport_area {
        if plan_debug_enabled() {
            eprintln!(
                "FLAMEWM_PLAN full reason=region_too_large area={} viewport={} rect={}x{}+{}+{}",
                region.area(),
                viewport_area,
                region.width,
                region.height,
                region.x,
                region.y
            );
        }
        return RedrawPlan::Full;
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

/// Whether translucent fills and images may take the region path. A window backdrop snapshot that
/// is absent or unchanged, and no surface backdrop, means nothing outside the window is sampled.
pub(crate) fn region_translucent(
    window_backdrop_present: bool,
    window_backdrop_unchanged: bool,
    surface_backdrop_present: bool,
) -> bool {
    (!window_backdrop_present || window_backdrop_unchanged) && !surface_backdrop_present
}

/// Edge strips for a list whose only differences are rects that moved or resized (same variant,
/// colour, radius and stroke width), such as the rubber-band marquee. Pixels inside every changed
/// rect's old-and-new overlap, shrunk by the paint reach, are identical in both frames, so only the
/// ring between that core and the old-or-new outer box needs repainting. `None` when any other
/// kind of change is present; the caller then uses the single [`diff_region`] box.
pub(crate) fn diff_strips(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
) -> Option<Vec<PixelRegion>> {
    if old.len() != new.len() {
        return None;
    }
    // At most one strip per changed command; size once instead of regrowing per push.
    let mut strips = Vec::with_capacity(old.len());
    for (before, after) in old.iter().zip(new) {
        if before == after {
            continue;
        }
        let (a, b, reach) = match (before, after) {
            (
                PaintCommand::FillRect {
                    rect: a,
                    color: ca,
                    radius: ra,
                },
                PaintCommand::FillRect {
                    rect: b,
                    color: cb,
                    radius: rb,
                },
            ) if ca == cb && ra == rb => (*a, *b, *ra),
            (
                PaintCommand::StrokeRect {
                    rect: a,
                    color: ca,
                    width: wa,
                    radius: ra,
                },
                PaintCommand::StrokeRect {
                    rect: b,
                    color: cb,
                    width: wb,
                    radius: rb,
                },
            ) if ca == cb && wa == wb && ra == rb => (*a, *b, wa.max(*ra)),
            _ => return None,
        };
        let pad = reach.ceil() + 2.0;
        let grow = |r: Rect| Rect {
            x: r.x - pad,
            y: r.y - pad,
            width: r.width + 2.0 * pad,
            height: r.height + 2.0 * pad,
        };
        let (oa, ob) = (
            pixel_region(grow(a), viewport),
            pixel_region(grow(b), viewport),
        );
        let outer = match (oa, ob) {
            (Some(p), Some(q)) => {
                let x0 = p.x.min(q.x);
                let y0 = p.y.min(q.y);
                let x1 = (p.x + p.width as i32).max(q.x + q.width as i32);
                let y1 = (p.y + p.height as i32).max(q.y + q.height as i32);
                (x0, y0, x1, y1)
            }
            (Some(p), None) | (None, Some(p)) => {
                (p.x, p.y, p.x + p.width as i32, p.y + p.height as i32)
            }
            (None, None) => continue,
        };
        // Core: overlap of both rects, shrunk by the reach and rounded inward.
        let ix0 = ((a.x.max(b.x) + pad).ceil() as i32).max(outer.0);
        let iy0 = ((a.y.max(b.y) + pad).ceil() as i32).max(outer.1);
        let ix1 = (((a.x + a.width).min(b.x + b.width) - pad).floor() as i32).min(outer.2);
        let iy1 = (((a.y + a.height).min(b.y + b.height) - pad).floor() as i32).min(outer.3);
        let mut push = |x0: i32, y0: i32, x1: i32, y1: i32| {
            if x1 > x0 && y1 > y0 {
                strips.push(PixelRegion {
                    x: x0,
                    y: y0,
                    width: (x1 - x0) as u32,
                    height: (y1 - y0) as u32,
                });
            }
        };
        if ix1 <= ix0 || iy1 <= iy0 {
            push(outer.0, outer.1, outer.2, outer.3);
        } else {
            push(outer.0, outer.1, outer.2, iy0);
            push(outer.0, iy1, outer.2, outer.3);
            push(outer.0, iy0, ix0, iy1);
            push(ix1, iy0, outer.2, iy1);
        }
    }
    (!strips.is_empty()).then_some(strips)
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

/// Real base freshness from the latch consumed by `redraw`. A completed Full (or Skip) repaint
/// leaves a full base; a region paint leaves a mixed backbuffer, which must choose `Full` rather
/// than extend the incremental chain.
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

/// Smallest region that covers both, for accumulating a damage plan.
fn merge_region(union: Option<PixelRegion>, bounds: PixelRegion) -> PixelRegion {
    match union {
        None => bounds,
        Some(u) => {
            let x0 = u.x.min(bounds.x);
            let y0 = u.y.min(bounds.y);
            let x1 = (u.x + u.width as i32).max(bounds.x + bounds.width as i32);
            let y1 = (u.y + u.height as i32).max(bounds.y + bounds.height as i32);
            PixelRegion {
                x: x0,
                y: y0,
                width: (x1 - x0) as u32,
                height: (y1 - y0) as u32,
            }
        }
    }
}

/// Smallest region that covers every command whose old or new form differs. Equal command
/// lists give `None`. Pixels outside the region see the same sequence of covering commands
/// in both lists, so they are unchanged.
pub(crate) fn diff_region(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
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
            let bounds = command_bounds(command, viewport)?;
            union = Some(merge_region(union, bounds));
        }
    }
    union
}

/// [`diff_region`] for a changed command count too: a selection border added or removed by a
/// marquee toggle shifts every later command, so index pairing would report the whole tail.
/// Equal prefix and suffix commands are trimmed; the region covers every command left on
/// either side, so a pixel outside it is covered by the same command sequence in both lists.
pub(crate) fn diff_region_any(
    old: &[PaintCommand],
    new: &[PaintCommand],
    viewport: (u32, u32),
) -> Option<PixelRegion> {
    if old.len() == new.len() {
        return diff_region(old, new, viewport);
    }
    let mut start = 0;
    while start < old.len() && start < new.len() && old[start] == new[start] {
        start += 1;
    }
    let (mut end_old, mut end_new) = (old.len(), new.len());
    while end_old > start && end_new > start && old[end_old - 1] == new[end_new - 1] {
        end_old -= 1;
        end_new -= 1;
    }
    // A clip push or pop changes how every later command is clipped, so the unchanged suffix
    // is not provably unchanged: fall back to a full repaint.
    if old[start..end_old]
        .iter()
        .chain(&new[start..end_new])
        .any(|command| {
            matches!(
                command,
                PaintCommand::PushClip { .. } | PaintCommand::PopClip
            )
        })
    {
        return None;
    }
    let mut union: Option<PixelRegion> = None;
    for command in old[start..end_old].iter().chain(&new[start..end_new]) {
        let bounds = command_bounds(command, viewport)?;
        union = Some(merge_region(union, bounds));
    }
    union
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
        let strips = diff_strips(&old, &new, VIEW).expect("resized rect");
        let whole = diff_region(&old, &new, VIEW).expect("box");
        let strip_area: u64 = strips.iter().map(|s| s.area()).sum();
        assert!(strip_area < whole.area());
        // The shared interior (old rect shrunk by the reach) is never repainted.
        let core = PixelRegion {
            x: 110,
            y: 110,
            width: 20,
            height: 10,
        };
        assert!(strips.iter().all(|s| !s.intersects(core)));
        // A colour change is not a pure move: no strips.
        let recoloured = vec![fill(100.0, 100.0, 60.0, 50.0, 255)];
        assert_eq!(diff_strips(&old, &recoloured, VIEW), None);
    }

    /// A close move keeps its four thin rings: their shared core is most of the box, so merging
    /// would repaint many pixels to save three copies. A far jump leaves little core, so one box
    /// is cheaper than four repeated clear/blit/replay/copy sequences.
    #[test]
    fn strip_paint_adapts_to_sparse_or_dense_damage() {
        const VIEW: (u32, u32) = (400, 300);
        let plan = |dx: f32| {
            let old = vec![fill(100.0, 100.0, 40.0, 30.0, 128)];
            let new = vec![fill(100.0 + dx, 100.0, 40.0, 30.0, 128)];
            let region = diff_region(&old, &new, VIEW).expect("moved rect");
            let strips = diff_strips(&old, &new, VIEW).expect("moved rect strips");
            strips_for_paint(region, strips)
        };
        let close = plan(1.0);
        assert!(close.len() > 1, "a one-pixel move keeps its edge rings");
        let far = plan(25.0);
        assert_eq!(far.len(), 1, "a far jump collapses to one region");
        assert_eq!(
            far[0],
            diff_region(
                &[fill(100.0, 100.0, 40.0, 30.0, 128)],
                &[fill(125.0, 100.0, 40.0, 30.0, 128)],
                VIEW,
            )
            .expect("jump box")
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
            translucent: true,
            interaction_only: true,
            full_latched: true,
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
            translucent: true,
            interaction_only: true,
            full_latched: false,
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
                translucent: true,
                interaction_only: true,
                full_latched: false,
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
        assert_eq!((bounds.x, bounds.y), (0, 40));
        assert_eq!(bounds.x + bounds.width as i32, 200);
        assert_eq!(bounds.y + bounds.height as i32, 70);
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
            translucent,
            interaction_only: false,
            full_latched: false,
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
        // The coverage mask reaches `ceil(3 * blur) + 4` past the glyph box; `size` is 12.
        assert!(bounds.x <= 50 - 12 - 10 && bounds.y <= 60 - 12 - 10);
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
            region_translucent(false, false, false),
            "no backdrop: desktop marquee"
        );
        assert!(region_translucent(true, true, false), "unchanged backdrop");
        assert!(
            !region_translucent(true, false, false),
            "changed backdrop samples outside"
        );
        assert!(!region_translucent(false, false, true), "surface backdrop");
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
}
