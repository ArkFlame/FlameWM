//! Region-paint eligibility, the planning-base latch and the env gates for the region path.

use super::*;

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

pub(super) fn plan_debug_enabled() -> bool {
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
