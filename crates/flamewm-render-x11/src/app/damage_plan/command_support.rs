//! Device bounds of paint commands and the predicates that admit commands to region paint.

use super::*;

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
pub(super) fn text_top_pad(size: f32) -> f32 {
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
        let device = super::super::surface_backdrop::node_device_rect(*rect, scale);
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
pub(super) fn region_supported(command: &PaintCommand, translucent: bool) -> bool {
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
pub(super) fn node_backdrops_replayable(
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
