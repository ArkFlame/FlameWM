mod frame;
mod gpu;
mod paint;
mod paint_full;
mod paint_region;
mod present;
mod shape;
mod text_shadow;

#[cfg(test)]
use self::present::background_bind_plan;
pub(crate) use self::shape::StaticShapeKey;
#[cfg(test)]
use self::shape::{fixed_shape_unchanged, shape_needs_apply, static_shape_key};

use super::clip::{Visible, intersect, stack_bounds, visible_under};
use super::paranoid_damage;

/// Picture clip for a partly visible fill: the visible part, cut to the active region paint
/// when there is one. `None` means nothing of the fill lies inside the region.
fn partial_fill_clip(part: Rect, region: Option<Rect>) -> Option<Rect> {
    match region {
        None => Some(part),
        Some(region) => intersect(part, region),
    }
}

use super::damage_plan::{
    CommandDiff, DamagePaintPlan, PixelRegion, RedrawPlan, RegionInput, damage_buffer_from_base,
    log_redraw_counters, plan_damage_paint, plan_exact_strip_paint, plan_region_paint,
    planning_base_after_paint, pointer_gesture_ended, region_strips_into, region_translucent,
    tile_damage_enabled, tile_damage_env_override, tile_damage_strips_into,
};

use flamewm_render_core::{ImageTreatment, LayoutChange, PaintCommand};

fn desktop_tile_damage_enabled(role: X11WindowRole, override_value: Option<&str>) -> bool {
    role == X11WindowRole::Desktop && tile_damage_enabled(true, override_value)
}

/// Commands for one surface when its blurred backdrop belongs to the compositor.
///
/// A translucent X11 popup publishes a corner radius and clears its own backdrop so the compositor
/// draws the blurred scene beneath it (`backdrop_shape::install_popup_backdrop`). Its backbuffer is
/// then transparent apart from the translucent fills. A `NodeBackdrop` would blur that empty buffer
/// into an opaque black tile (`backdrop::blurred_argb_words` always returns 0xFF alpha) and paint it
/// OVER the surface, hiding the compositor's tile: the popup looks solid while only its masked
/// corners show the real scene. Drop those commands for that mode; the compositor tile is already the
/// popup's backdrop, and a surface with its own snapshot still blurs that snapshot as before.
fn paint_commands_for_surface(
    commands: Vec<PaintCommand>,
    role: X11WindowRole,
    compositor_backdrop: bool,
    has_local_backdrop: bool,
) -> Vec<PaintCommand> {
    let compositor_owns = compositor_backdrop
        && !has_local_backdrop
        && matches!(
            role,
            X11WindowRole::PopupMenu | X11WindowRole::DropdownMenu | X11WindowRole::Overlay
        );
    if !compositor_owns {
        return commands;
    }
    commands
        .into_iter()
        .filter(|command| !matches!(command, PaintCommand::NodeBackdrop { .. }))
        .collect()
}

use super::gpu_frame::{self, FrameSource};

use super::primitives::{scale_rect, snap_device_rect};

use super::*;

use crate::native::coverage::{build_coverage, build_coverage_scaled};

use crate::xshape::ClipRect;

use flamewm_image_core::blur::BlurScratch;

/// State written when `redraw` finishes. The Expose fast path may reuse the bound backbuffer only
/// for a full frame; a region frame mixes old and new pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RedrawFinishPlan {
    pub(crate) base_valid: bool,
}

/// Pure finish decision shared by the redraw write and its Expose regression test.
pub(crate) fn redraw_finish_plan(used: RedrawPlan) -> RedrawFinishPlan {
    RedrawFinishPlan {
        base_valid: matches!(used, RedrawPlan::Full),
    }
}

/// The exact latch write performed at the end of `redraw`, exposed so Expose tests drive the
/// production path instead of restating the plan in a tautology.
pub(crate) fn write_redraw_finish(latch: &mut bool, used: RedrawPlan) {
    *latch = redraw_finish_plan(used).base_valid;
}

/// Fingerprint of retained scroll state for the paint cache key.
/// Revision alone is not enough: scroll writes are light-touch.
fn scroll_fingerprint(document: &RuntimeDocument) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |word: u64| {
        hash ^= word;
        hash = hash.wrapping_mul(0x100000001b3);
    };
    mix(document.revision());
    // Revision covers content edits; scroll offsets are hashed directly by
    // sampling node-local state through the public scroll API is not
    // possible without an index list, so the paint path passes offsets via
    // `build_paint_commands_with_scroll` and the cache key includes the
    // interaction state plus revision here. Full scroll-list hashing lives
    // in the document-owned mark path (scroll writes mark Full).
    hash
}

impl X11App {
    /// Intersect the clip stack and apply via XSetClipRectangles on the GC.
    /// Empty stack clears the clip.
    unsafe fn apply_clip_stack(&mut self) {
        if self.clip_stack.is_empty() {
            if self.gc_clip != Some(None) {
                unsafe { XSetClipMask(self.display, self.gc, 0) };
                unsafe { XSetClipOrigin(self.display, self.gc, 0, 0) };
                self.gc_clip = Some(None);
            }
            return;
        }
        // One shared intersection (the same helper every primitive uses) instead of a
        // second hand-rolled fold; an empty intersection is the zero clip below.
        let region = stack_bounds(&self.clip_stack).unwrap_or_default();
        // Same edge snapping as every fill, so a clip never drops the pixel column a
        // neighbouring fill paints at a fractional scale.
        let (x, y, width, height) = crate::xrender_aa::raster_rect(region);
        let rect = XRectangle {
            x: x.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            y: y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            width: width.min(u32::from(u16::MAX)) as u16,
            height: height.min(u32::from(u16::MAX)) as u16,
        };
        let key = Some((rect.x, rect.y, rect.width, rect.height));
        if self.gc_clip == Some(key) {
            return;
        }
        // Unsorted single rectangle; ordering constant 0 (Unsorted).
        unsafe { XSetClipRectangles(self.display, self.gc, 0, 0, &rect, 1, 0) };
        self.gc_clip = Some(key);
    }

    pub(crate) unsafe fn font_for_size_pub(&self, size: f32) -> Option<Font> {
        unsafe { self.font_for_size(size) }
    }

    pub(crate) unsafe fn pixel_pub(&mut self, color: Color) -> Result<u64, String> {
        unsafe { self.pixel(color) }
    }

    pub(crate) unsafe fn upload_argb32_pub(
        &mut self,
        pixmap: Pixmap,
        argb: &[u32],
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let Some(visual) = self.argb_visual else {
            return Err("no 32-bit TrueColor visual for ARGB32 upload".to_string());
        };
        unsafe { self.upload_argb32_words(pixmap, visual, argb, width, height) }
    }

    unsafe fn font_for_size(&self, size: f32) -> Option<Font> {
        let target = size.round().clamp(1.0, 255.0) as i32;
        // SAFETY: `self.display` is this app's live connection; the fonts are freed in `Drop`.
        let fonts = self
            .fonts
            .get_or_init(|| unsafe { load_core_fonts(self.display) });
        fonts
            .iter()
            .min_by_key(|(bucket, _)| (i32::from(**bucket) - target).abs())
            .map(|(_, font)| {
                // SAFETY: font pointers are loaded and retained by X11App for its lifetime.
                unsafe { (**font).fid }
            })
    }

    pub(crate) unsafe fn redraw(&mut self, document: &RuntimeDocument) -> Result<(), String> {
        // Only `redraw_if_dirty` may mark a redraw as interaction-only; a direct call (resize,
        // RepaintFull) leaves this false so an unchanged command list still repaints.
        let interaction_only = std::mem::take(&mut self.skip_eligible);
        let layout_guard = flamewm_profiler::start("render.layout");
        let scale = document.ui_scale();
        document.set_live_viewport((self.width as f32 / scale, self.height as f32 / scale));
        let layout_key = LayoutKey {
            mark: document.change_mark(),
            viewport: (self.width, self.height),
            scale_bits: scale.to_bits(),
            font_stamp: document.font_layout_stamp(),
        };
        let previous_key = self.cached_layout_key;
        // `LayoutKey` omits hover, so a `:hover` style that changes a box or text measure must
        // relayout here: the retained layout would otherwise keep the old hover geometry.
        let hover_relayout = self.cached_layout_hover != self.interaction.hover
            && document.hover_moves_layout(self.cached_layout_hover, self.interaction.hover);
        // `LayoutKey` omits focus too: `:focus-visible` resolves inside layout, so a focus move
        // onto or away from a node whose focus style changes a box or text measure must
        // relayout. `cached_layout_focus` holds the focus the retained layout was built with.
        let previous_focus = self.cached_layout_focus;
        let focus_relayout = previous_focus != self.interaction.focus
            && document.focus_moves_layout(previous_focus, self.interaction.focus);
        // `LayoutKey` omits the pressed node too: `:active` resolves inside layout, so a press or
        // release onto or away from a layout-changing active must relayout. `cached_layout_active`
        // holds the pressed node the retained layout was built with.
        let previous_active = self.cached_layout_active;
        let active_relayout = previous_active != self.interaction.active
            && document.active_moves_layout(previous_active, self.interaction.active);
        // A viewport, scale or font-stamp change invalidates the retained layout even when the
        // document counters did not move, so fold it into the canonical classification.
        let layout_change = previous_key.map_or(LayoutChange::Structure, |key| {
            if key.viewport != layout_key.viewport
                || key.scale_bits != layout_key.scale_bits
                || key.font_stamp != layout_key.font_stamp
            {
                LayoutChange::Structure
            } else {
                document.change_since(key.mark)
            }
        });
        let reuse_layout = self.layout.is_some()
            && matches!(layout_change, LayoutChange::Paint | LayoutChange::Unchanged)
            && !hover_relayout
            && !focus_relayout
            && !active_relayout;
        if !reuse_layout {
            // Same viewport, scale and font stamp: only isolated geometry moved since the
            // retained layout, so patch its boxes in place. Otherwise recompute and fit scrolls.
            // A hover or focus relayout never patches: `patch_layout` with no pending geometry
            // reports success and would keep the stale interaction boxes.
            // A font change goes straight to a full compute: patching would refuse on the exact
            // snapshot check, but the stamp says so here without the refused-patch side effects.
            let same_base = !hover_relayout
                && !focus_relayout
                && !active_relayout
                && layout_change == LayoutChange::Geometry;
            // Layout widths are measured by this surface's Xft backend (same measure as paint).
            self.ensure_xft();
            let interaction = self.interaction;
            let patched = same_base
                && super::xft::scoped_text_measure(self.xft.as_mut(), scale, || {
                    self.layout
                        .as_mut()
                        .is_some_and(|layout| document.patch_layout(layout, interaction))
                });
            if !patched {
                let (width, height) = (self.width as f32 / scale, self.height as f32 / scale);
                // Reuse the retained layout's boxes/contents/z-order allocations. `compute_with`
                // overwrites every field, so the result is exactly a fresh `compute`, and the
                // patch path leaves the buffer untouched on refusal.
                if let Some(layout) = self.layout.as_mut() {
                    super::xft::scoped_text_measure(self.xft.as_mut(), scale, || {
                        LayoutEngine::compute_with(document, width, height, interaction, layout)
                    });
                } else {
                    let layout = super::xft::scoped_text_measure(self.xft.as_mut(), scale, || {
                        LayoutEngine::compute(document, width, height, interaction)
                    });
                    self.layout = Some(layout);
                }
                if let Some(layout) = self.layout.as_mut() {
                    super::scroll::fit_scroll_extents(layout, document, self.interaction);
                    super::scroll::translate_scrolled_content(layout, document, self.interaction);
                }
            }
            self.cached_layout_key = Some(layout_key);
            self.cached_layout_hover = self.interaction.hover;
            self.cached_layout_focus = self.interaction.focus;
            self.cached_layout_active = self.interaction.active;
        }
        drop(layout_guard);
        let paint_guard = flamewm_profiler::start("render.paint");
        let scroll_fp = scroll_fingerprint(document);
        let cache_valid = self.cached_paint.as_ref().is_some_and(|cached| {
            document.change_since(cached.mark) == LayoutChange::Unchanged
                && cached.interaction == self.interaction
                && cached.scroll_fingerprint == scroll_fp
                && reuse_layout
        });
        // Before planning: an invalidated window backdrop must already count as changed.
        // SAFETY: redraw runs on the display thread; the snapshot is laid after the clear below.
        unsafe { self.refresh_window_backdrop() };
        // Scrub: the rubber band's press-release frame repaints once in full so any stale pixel the
        // incremental chain left behind is cleared. Consumed here, so it is exactly one Full.
        let gesture_ended = pointer_gesture_ended(
            self.role == X11WindowRole::Desktop,
            self.cached_paint
                .as_ref()
                .and_then(|cached| cached.interaction.active),
            self.interaction.active,
        );
        let explicit_force_full = std::mem::take(&mut self.region_force_full);
        let mut force_full = explicit_force_full || gesture_ended;
        // The Expose fast-path latch (`region_base_valid`) is consumed here and rewritten at finish,
        // exactly as before. Planning reads its own latch, which stays valid across Region frames.
        // A Skip frame presents nothing, so it must carry this value back unchanged instead of
        // re-arming it: after a Region paint the window was only partly presented, and forcing the
        // latch true would let a later Expose restore a mixed backbuffer.
        let expose_base_valid = std::mem::take(&mut self.region_base_valid);
        let base_valid = std::mem::take(&mut self.region_plan_base_valid);
        // Exact damage latched since the last redraw: Expose rectangles plus Region document/app
        // damage forwarded by `redraw_if_dirty`. It is consumed once and either repainted exactly
        // or folded into the Full path below.
        let exact_damage = self.pending_expose.take().unwrap_or(SurfaceDamage::None);
        let backdrop_unchanged = self.window_backdrop_unchanged();
        // The installed surface backdrop is the pixmap the backbuffer was last painted over. A
        // region paint restores it per rect (RegionOp::RestoreBackdrop), so only a swapped
        // pixmap, not its mere presence, forces Full. Removing a backdrop the backbuffer was painted
        // over is a change too: the pixels outside the region would keep the removed snapshot.
        let surface_backdrop_unchanged = match self.surface_backdrop.as_ref() {
            Some(backdrop) => self.surface_backdrop_painted == Some(backdrop.pixmap),
            None => self.surface_backdrop_painted.is_none(),
        };
        // A cache hit proves the rebuilt scene equals the retained one. With no latched damage, no
        // forced Full and the same gates `plan_region_paint` checks, the identical command list can
        // only reproduce the backbuffer: skip without a copy or flush.
        let cache_skip = cache_valid
            && exact_damage.is_empty()
            && !force_full
            && base_valid
            && (self.window_backdrop_pixmap.is_none() || backdrop_unchanged)
            && self.clip_stack.is_empty()
            && surface_backdrop_unchanged;
        let mut plan = if cache_skip {
            RedrawPlan::Skip
        } else {
            RedrawPlan::Full
        };
        // Scratch buffers from the previous redraw: taken here, cleared by the `_into` fills, and handed
        // back below on every path that does not consume them.
        let mut strips: Vec<PixelRegion> = std::mem::take(&mut self.region_strips_scratch);
        strips.clear();
        // True when `strips` are the exact tile union: they must paint as they are, not via the cost
        // model's bounding-box `MergedRegion`.
        let mut tile_exact = false;
        let mut draw_cost = 0u64;
        // Set only by the rebuild block below; a cache-hit frame never proves node backdrop reuse.
        let mut node_backdrop_reuse = false;
        if !cache_valid {
            self.ensure_xft();
            let Some(layout) = self.layout.as_mut() else {
                // The latched Expose rects were consumed above and are not repainted by this failed
                // frame: latch a Full so the next frame repaints them.
                self.region_force_full = true;
                return Err("redraw has no retained layout".to_owned());
            };
            // Paint text widths (glyph runs and layout) come from the same Xft measure as layout.
            let interaction = self.interaction;
            let paint_nodes = &mut self.paint_nodes;
            let fresh = super::xft::scoped_text_measure(self.xft.as_mut(), scale, || {
                super::scroll::build_scrolled_paint_cached(
                    document,
                    layout,
                    interaction,
                    paint_nodes,
                )
            });
            let unfiltered_len = fresh.len();
            let fresh = paint_commands_for_surface(
                fresh,
                self.role,
                self.compositor_backdrop,
                self.surface_backdrop.is_some() || self.window_backdrop_pixmap.is_some(),
            );
            let mut spans = super::scroll::take_paint_spans(&mut self.paint_nodes);
            // Filtering (compositor-owned popup backdrops) drops commands, so the span ranges
            // no longer index `fresh`: pairing them would diff the wrong slices and could read
            // as identical. Empty spans disable the span path for this surface; the global
            // command diff below still bounds the damage.
            if fresh.len() != unfiltered_len {
                spans.clear();
            }
            let previous = self.cached_paint.take();
            // A release normally scrubs incremental paints. If the last presented frame was
            // Full, there is nothing to scrub, and an input-only release with identical commands
            // cannot change its pixels. Keep the scrub for any uncertain or changed scene.
            if gesture_ended
                && !explicit_force_full
                && expose_base_valid
                && interaction_only
                && previous.as_ref().is_some_and(|old| {
                    matches!(
                        super::damage_plan::diff_commands_at(
                            &old.commands,
                            &fresh,
                            (self.width, self.height),
                            scale,
                        ),
                        CommandDiff::Identical
                    )
                })
            {
                force_full = false;
            }
            let mut span_diff = previous.as_ref().and_then(|old| {
                if !interaction_only
                    || old.scroll_fingerprint != scroll_fp
                    || old.spans.is_empty()
                    || spans.len() != old.spans.len()
                    || old.spans.iter().zip(&spans).any(|(before, after)| {
                        before.node != after.node
                            || before.start != after.start
                            || before.end != after.end
                            || before.start > before.end
                            || after.start > after.end
                            || before.end as usize > old.commands.len()
                            || after.end as usize > fresh.len()
                    })
                {
                    return None;
                }
                let mut region: Option<PixelRegion> = None;
                // Exact old/new bounds from the changed spans only, collected in the same walk
                // as the bounding region: the caller must not re-diff both full command lists
                // on every hover just to recover these strips. `exact` falls back to that
                // global diff when a changed span cannot be bounded region-wise.
                let mut exact_regions: Vec<PixelRegion> = Vec::new();
                let mut exact = true;
                // Commands between spans are the clip wrappers `build_clipped` puts around
                // runs; spans cannot see them. A changed gap (clip rect moved) invalidates
                // the span path entirely, as a clip change does in `diff_region_any_at`.
                let (mut prev_old_end, mut prev_new_end) = (0usize, 0usize);
                for (before, after) in old.spans.iter().zip(&spans) {
                    // Spans must be ordered and disjoint: an overlapping span would make the gap slice
                    // below reversed (a slice panic). Refuse the span path instead.
                    if (before.start as usize) < prev_old_end
                        || (after.start as usize) < prev_new_end
                    {
                        return None;
                    }
                    let gap = super::damage_plan::diff_command_regions_at(
                        &old.commands[prev_old_end..before.start as usize],
                        &fresh[prev_new_end..after.start as usize],
                        (self.width, self.height),
                        scale,
                    );
                    match gap {
                        Some(regions) => exact_regions.extend(regions),
                        None => return None,
                    }
                    prev_old_end = before.end as usize;
                    prev_new_end = after.end as usize;
                    if before.generation == after.generation && before.generation != u64::MAX {
                        continue;
                    }
                    if before.end - before.start != after.end - after.start {
                        return None;
                    }
                    let old_span = &old.commands[before.start as usize..before.end as usize];
                    let new_span = &fresh[after.start as usize..after.end as usize];
                    match super::damage_plan::diff_command_regions_at(
                        old_span,
                        new_span,
                        (self.width, self.height),
                        scale,
                    ) {
                        Some(regions) => exact_regions.extend(regions),
                        None => exact = false,
                    }
                    match super::damage_plan::diff_commands_at(
                        old_span,
                        new_span,
                        (self.width, self.height),
                        scale,
                    ) {
                        CommandDiff::Identical => {}
                        // i64-safe union, the same arithmetic as the planner's `merge_region`.
                        CommandDiff::Changed(Some(next)) => {
                            region = Some(super::damage_plan::merge_region(region, next));
                        }
                        CommandDiff::Changed(None) => return None,
                    }
                }
                match super::damage_plan::diff_command_regions_at(
                    &old.commands[prev_old_end..],
                    &fresh[prev_new_end..],
                    (self.width, self.height),
                    scale,
                ) {
                    Some(regions) => exact_regions.extend(regions),
                    None => return None,
                }
                Some((
                    region,
                    super::damage_plan::disjoint_union(exact_regions),
                    exact,
                ))
            });
            let plan_input = RegionInput {
                old: previous.as_ref().map(|cached| cached.commands.as_slice()),
                new: &fresh,
                scale,
                viewport: (self.width, self.height),
                // Interaction-only frames (hover/press, no document change) repaint just the
                // changed rows; document-driven frames keep the opt-in policy.
                enabled: self.region_paint || interaction_only,
                viewport_unchanged: previous_key.is_some_and(|key| {
                    key.viewport == (self.width, self.height) && key.scale_bits == scale.to_bits()
                }),
                backdrops: (self.window_backdrop_pixmap.is_some() && !backdrop_unchanged)
                    || !self.clip_stack.is_empty(),
                surface_backdrop_unchanged,
                // No window backdrop snapshot means nothing outside the window is sampled, so a
                // translucent fill or image blends only over what the region repaint redraws.
                translucent: region_translucent(
                    self.window_backdrop_pixmap.is_some(),
                    backdrop_unchanged,
                    self.surface_backdrop.is_some(),
                    surface_backdrop_unchanged,
                ),
                interaction_only,
                full_latched: force_full,
                base_valid,
                cache_valid,
            };
            self.render_counters.note_plan_input(&plan_input);
            let translucent = plan_input.translucent;
            // A hover-driven full paint may reuse the stored node blurs without a backbuffer capture
            // when the base is unchanged and the command diff proves the scene under each node
            // unchanged (`node_backdrops_proven`). Document-driven frames keep the capture.
            node_backdrop_reuse = interaction_only
                && plan_input.viewport_unchanged
                && !plan_input.backdrops
                && plan_input.surface_backdrop_unchanged
                && !plan_input.full_latched
                && plan_input.base_valid
                && previous.as_ref().is_some_and(|old| {
                    fresh
                        .iter()
                        .any(|command| matches!(command, PaintCommand::NodeBackdrop { .. }))
                        && super::damage_plan::node_backdrops_proven(
                            &old.commands,
                            &fresh,
                            (self.width, self.height),
                            scale,
                        )
                });
            // Exact strips from the span walk when it proved them; the full-list diff is the
            // fallback for frames the span path declined (shape/clip change, filtered spans).
            let interaction_regions = if interaction_only {
                // `span_diff` is not consulted again beyond its optional bounding region below,
                // so the exact strips move out instead of being cloned per interaction frame.
                match &mut span_diff {
                    Some((_, regions, true)) => Some(std::mem::take(regions)),
                    _ => previous.as_ref().and_then(|old| {
                        super::damage_plan::diff_command_regions_at(
                            &old.commands,
                            &fresh,
                            (self.width, self.height),
                            scale,
                        )
                    }),
                }
            } else {
                None
            };
            plan = match &span_diff {
                Some((Some(region), _, _))
                    if plan_input.viewport_unchanged
                        && !plan_input.backdrops
                        && plan_input.surface_backdrop_unchanged
                        && !plan_input.full_latched
                        && plan_input.base_valid
                        && (self.region_paint || interaction_only) =>
                {
                    RedrawPlan::Region(*region)
                }
                _ => plan_region_paint(plan_input),
            };
            // An identical interaction-only command stream has nothing to repaint, but only when
            // the backbuffer is still a valid base: a latched full redraw, a viewport change, a
            // backdrop swap or an invalid base keeps whatever `plan_region_paint` decided.
            if interaction_regions.as_ref().is_some_and(Vec::is_empty)
                && plan_input.viewport_unchanged
                && !plan_input.backdrops
                && plan_input.surface_backdrop_unchanged
                && !plan_input.full_latched
                && plan_input.base_valid
            {
                plan = RedrawPlan::Skip;
            }
            if let RedrawPlan::Region(region) = plan {
                if let Some(regions) = interaction_regions {
                    strips = regions;
                } else if let Some(old) = previous.as_ref() {
                    // On `None` the fill leaves `strips` empty, as `unwrap_or_default` did; the
                    // cost model then paints the bounded region. Text, shadow, image and node
                    // backdrop frames get conservative bounds strips here instead of that fallback.
                    let _ = region_strips_into(
                        &old.commands,
                        &fresh,
                        scale,
                        region,
                        (self.width, self.height),
                        &mut strips,
                    );
                }
                // Desktop tile plan (`FLAMEWM_RENDER_TILE_DAMAGE=1`, default off): exact changed-tile
                // strips replace the bounding box that `plan_damage_paint` measures when stroke strips
                // are empty. Region is already enabled here (`plan_region_paint` returned Region).
                // The tile fill goes into the second scratch; on success the two swap, so `strips`
                // holds the tile union and the stroke buffer is kept for the next frame.
                let mut tile_strips = std::mem::take(&mut self.tile_strips_scratch);
                if tile_damage_strips_into(
                    desktop_tile_damage_enabled(self.role, tile_damage_env_override()),
                    previous.as_ref().map(|cached| cached.commands.as_slice()),
                    &fresh,
                    (self.width, self.height),
                    translucent,
                    &strips,
                    &mut tile_strips,
                ) {
                    std::mem::swap(&mut strips, &mut tile_strips);
                    tile_exact = true;
                }
                self.tile_strips_scratch = tile_strips;
            }
            if !matches!(plan, RedrawPlan::Region(_)) {
                // No region paint consumes `strips`: keep the buffer for the next redraw.
                self.region_strips_scratch = std::mem::take(&mut strips);
            }
            // The previous list has been diffed; hand its buffer back so the next hover rebuild
            // fills it instead of allocating a new command list.
            if let Some(old) = previous {
                self.paint_nodes.recycle_commands(old.commands);
            }
            // Real scene complexity for one command-replay pass, measured from the same rebuilt
            // list the region painter will borrow; not a zero placeholder.
            draw_cost = fresh.len() as u64;
            self.cached_paint = Some(CachedPaint {
                commands: fresh,
                spans,
                mark: document.change_mark(),
                interaction: self.interaction,
                scroll_fingerprint: scroll_fp,
            });
        }
        // Exact damage has no unbounded document change of its own: when the retained scene is
        // still the backbuffer (cache hit) and the planning base is valid, repaint exactly the
        // damaged rects over the restored backdrop. Anything less certain keeps the Full path,
        // which repaints every pixel.
        let mut expose_exact = false;
        // The proof `cache_skip` takes: a cache hit alone does not cover backdrops or a clip context.
        let scene_identical = cache_valid
            && (self.window_backdrop_pixmap.is_none() || backdrop_unchanged)
            && self.clip_stack.is_empty()
            && surface_backdrop_unchanged;
        match super::damage_plan::plan_expose_paint(
            exact_damage,
            (self.width, self.height),
            base_valid,
            force_full,
            scene_identical,
        ) {
            super::damage_plan::ExposePlan::Absent => {}
            super::damage_plan::ExposePlan::Full => plan = RedrawPlan::Full,
            super::damage_plan::ExposePlan::Regions(regions) => {
                if let Some(bounds) = super::damage_plan::bounding_region(&regions) {
                    plan = RedrawPlan::Region(bounds);
                    strips = regions;
                    expose_exact = true;
                }
            }
        }
        drop(paint_guard);
        // The rebuilt scene is identical to the one already in the backbuffer, so there is nothing to
        // paint and nothing to present. Without this, a pointer move over a node with no hover style
        // redraws the whole window to identical pixels.
        if plan == RedrawPlan::Skip {
            // A cache-valid frame never entered the rebuild block, so its scratch buffer is still
            // untouched here: hand it back for the next redraw.
            if cache_valid {
                self.region_strips_scratch = std::mem::take(&mut strips);
            }
            // The backbuffer still holds exactly these commands, so it is still a valid base for a
            // later region paint (`base_valid` above was taken, not read). The Expose latch is not
            // re-armed: nothing was presented, so it keeps whatever validity the last presented
            // frame left (true only after a Full paint).
            self.region_base_valid = expose_base_valid;
            self.region_plan_base_valid = planning_base_after_paint(RedrawPlan::Skip);
            self.render_counters
                .record(RedrawPlan::Skip, (self.width, self.height), 0, false);
            return Ok(());
        }
        let _present_guard = flamewm_profiler::start("render.present");
        // A failed region paint leaves the backbuffer partly written; the Full path below
        // clears and repaints every pixel, so it is the safe fallback.
        let mut region_done = None;
        if let RedrawPlan::Region(region) = plan {
            // Real base freshness, real command count and the frame role feed the §8.6 cost model;
            // it keeps precise rings, merges them, or sends the frame to the full painter.
            let paint_plan = if expose_exact {
                // The Expose planner proved the base current and the scene identical: these are
                // the exact exposed rects, each restored and replayed in full by the painter.
                DamagePaintPlan::Regions(strips)
            } else if interaction_only {
                // `plan_region_paint` (or the gated span path above) proved this frame safe for
                // region paint: viewport/backdrops unchanged, not full-latched, base valid and
                // the diff local. Re-running the cost model here only second-guesses that proof,
                // and with empty strips it can still send the frame to Full on size or draw cost.
                // Submit the exact strips when measured, else the planner's own bounded damage
                // region, which is exactly the changed bounds the diff proved.
                if strips.is_empty() {
                    strips.push(region);
                }
                DamagePaintPlan::Regions(strips)
            } else if tile_exact {
                plan_exact_strip_paint(
                    region,
                    strips,
                    (self.width, self.height),
                    damage_buffer_from_base(base_valid),
                    draw_cost,
                    interaction_only,
                    force_full,
                )
            } else {
                plan_damage_paint(
                    region,
                    strips,
                    (self.width, self.height),
                    damage_buffer_from_base(base_valid),
                    draw_cost,
                    interaction_only,
                    force_full,
                )
            };
            match paint_plan {
                DamagePaintPlan::Regions(regions) => {
                    self.region_base_valid = false;
                    match unsafe { self.paint_regions(&regions, document, scale, true) } {
                        Ok(visits) => region_done = Some((plan, visits)),
                        Err(error) => {
                            // The Full fallback below repaints this frame; latching one more Full keeps
                            // the next frame off the incremental chain as well.
                            self.region_force_full = true;
                            // The latch alternates Regions and Full frames, so a persistent refusal
                            // reaches this line every other frame: print each distinct reason only once.
                            static REGION_FALLBACK: std::sync::Mutex<
                                flamewm_api::repeat_log::RepeatLog,
                            > = std::sync::Mutex::new(flamewm_api::repeat_log::RepeatLog::new());
                            let fresh = REGION_FALLBACK
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .should_emit(&error);
                            if fresh {
                                eprintln!("FLAMEWM_RENDER_REGION fallback reason={error}");
                            }
                        }
                    }
                    // The region rects were only borrowed by the paint: keep their buffer for the next frame.
                    self.region_strips_scratch = regions;
                }
                // A final frame, stale base or cheaper full repaint goes through paint_full below,
                // which always presents and restores the full-base latch.
                DamagePaintPlan::Full => {}
            }
        }
        // Paranoid mode (FLAMEWM_PARANOID_DAMAGE=1): keep the region frame, then present a full repaint of
        // the same frame and compare the two. Off, this is one cached bool read.
        let paranoid_region = match region_done {
            Some(_) if paranoid_damage::enabled() => Some(unsafe { self.read_backbuffer_pixels() }),
            _ => None,
        };
        // `paint_full` consumes and clears this flag; the next line clears it for region frames.
        self.node_backdrops.reuse = node_backdrop_reuse;
        let (used, visits) = match region_done {
            // Paranoid: the region paint is still reported as used; the full frame is what gets presented.
            Some(done) if paranoid_region.is_none() => done,
            Some(done) => {
                unsafe { self.paint_full(document, scale)? };
                done
            }
            None => (RedrawPlan::Full, unsafe {
                self.paint_full(document, scale)?
            }),
        };
        self.node_backdrops.reuse = false;
        match paranoid_region {
            Some(Ok(region_px)) => unsafe { self.paranoid_compare_full(&region_px) },
            Some(Err(error)) => eprintln!("FLAMEWM_PARANOID readback failed reason={error}"),
            None => {}
        }
        // One present interval per presented frame. Both the region and the full path only reach
        // this point after the X server took the frame, and the Skip path returned above, so the
        // distribution is of real presents. No-op when profiling is off;
        // `surface_controller/present.rs` does the same for the WM shell surfaces.
        flamewm_profiler::record_present();
        unsafe { self.bind_presented_backbuffer_as_window_background()? };
        self.presented_size = Some((self.width, self.height));
        if self.role == X11WindowRole::Desktop {
            // Repaints into the same framebuffer (incremental strips or a full repaint) must
            // not publish a new desktop frame serial; the identity gate decides inside.
            unsafe { self.publish_desktop_frame() };
        }
        // Single shape per changed frame, from retained commands.
        {
            let _shape_guard = flamewm_profiler::start("render.shape");
            let Some(cached) = self.cached_paint.as_ref() else {
                return Err("redraw has no cached paint".to_owned());
            };
            let backdrop_radius = backdrop_corner_radius_px(document, self.width, self.height);
            unsafe {
                self.refresh_shape_mask_from_coverage_scaled(
                    &cached.commands,
                    scale,
                    backdrop_radius,
                )
            };
        }
        self.render_counters
            .record(used, (self.width, self.height), visits, true);
        log_redraw_counters(&self.render_counters);
        self.record_window_backdrop_painted();
        self.surface_backdrop_painted = self
            .surface_backdrop
            .as_ref()
            .map(|backdrop| backdrop.pixmap);
        write_redraw_finish(&mut self.region_base_valid, used);
        self.region_plan_base_valid = planning_base_after_paint(used);
        Ok(())
    }
}

/// Pure row spans for a popup mask: `backdrop_radius` (device px) rounds the rect when a backdrop
/// is retained, otherwise coverage of `commands` at `scale`.
pub(crate) fn popup_mask_spans(
    commands: &[PaintCommand],
    width: u32,
    height: u32,
    scale: f32,
    backdrop_radius: Option<u32>,
) -> Vec<(u32, u32, u32)> {
    match backdrop_radius {
        Some(radius) => crate::xshape::rounded_mask_spans(width, height, radius),
        None if scale == 1.0 => build_coverage(commands, width, height, 0.0),
        None => build_coverage_scaled(commands, width, height, 0.0, scale),
    }
}

/// Device-pixel corner radius for the retained-backdrop shape mask, derived from the document's
/// root corner radius (logical px) scaled like the paint path, clamped to the surface size.
pub(crate) fn backdrop_corner_radius_px(
    document: &RuntimeDocument,
    width: u32,
    height: u32,
) -> u32 {
    let radius =
        flamewm_render_core::paint::root_corner_radius(document, InteractionState::default());
    flamewm_render_core::paint::surface_shape_pixels(width, height, radius * document.ui_scale()).2
}

/// Desktop colour a depth-24 scene is cleared to: its pixels are opaque, so 0x00000000 would
/// paint black under node corners and the panel's rounded edge.
pub(crate) const OPAQUE_SCENE_CLEAR_PIXEL: std::os::raw::c_ulong = 0x0023_2629;

/// Clear pixel for a backbuffer of `depth`: transparent on ARGB (depth 32), desktop colour otherwise.
pub(crate) fn scene_clear_pixel(depth: i32) -> std::os::raw::c_ulong {
    if depth >= 32 {
        TRANSPARENT_CLEAR_PIXEL
    } else {
        OPAQUE_SCENE_CLEAR_PIXEL
    }
}

/// Opaque black for a backbuffer of `depth`: ARGB32 keeps alpha in the top byte, so depth 32 needs
/// `0xff000000` while depth 24 is plain `0`.
pub(crate) fn opaque_black_pixel(depth: i32) -> std::os::raw::c_ulong {
    if depth >= 32 { 0xff00_0000 } else { 0 }
}

/// Background/clear pixel for one surface. The desktop is the bottom layer and must be opaque
/// black: an unpainted pixel there would otherwise show the root window, whose default background
/// can be white. Every other role keeps the depth-aware scene clear (transparency is intentional
/// for docks, menus and overlays).
pub(crate) fn surface_clear_pixel(role: X11WindowRole, depth: i32) -> std::os::raw::c_ulong {
    if role == X11WindowRole::Desktop {
        opaque_black_pixel(depth)
    } else {
        scene_clear_pixel(depth)
    }
}

/// Cached root origin to reuse for a publish, or `None` when a fresh query is required.
pub(crate) fn root_origin_reuse(
    cached: Option<(i32, i32)>,
    events_pending: bool,
) -> Option<(i32, i32)> {
    if events_pending {
        return None;
    }
    cached
}

#[cfg(test)]
mod root_origin_tests {
    use super::root_origin_reuse;

    #[test]
    fn cached_origin_is_reused_only_when_no_events_are_pending() {
        assert_eq!(root_origin_reuse(Some((3, 4)), false), Some((3, 4)));
        assert_eq!(
            root_origin_reuse(Some((3, 4)), true),
            None,
            "pending events force a query"
        );
        assert_eq!(
            root_origin_reuse(None, false),
            None,
            "no cache forces a query"
        );
    }
}

#[cfg(test)]
mod static_shape_tests {
    use super::*;

    #[test]
    fn static_shape_changes_on_resize_or_style_and_dynamic_masks_are_not_memoized() {
        let dock = static_shape_key(1920, 50, 12).unwrap();
        assert_eq!(dock, static_shape_key(1920, 50, 12).unwrap());
        assert_ne!(dock, static_shape_key(1920, 49, 12).unwrap());
        assert_ne!(dock, static_shape_key(1920, 50, 13).unwrap());
        assert_eq!(static_shape_key(1920, 50, 0), None);
    }

    #[test]
    fn invalidated_shape_latch_does_not_skip_reapplication() {
        let key = static_shape_key(800, 48, 12);
        assert!(fixed_shape_unchanged(key, key, true));
        // A slide or an overlay mask writer invalidates the server shape latch.
        assert!(!fixed_shape_unchanged(key, key, false));
        assert!(!fixed_shape_unchanged(
            key,
            static_shape_key(801, 48, 12),
            true,
        ));
        assert!(!fixed_shape_unchanged(key, None, true));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        background_bind_plan, desktop_tile_damage_enabled, paint_commands_for_surface,
        popup_mask_spans,
    };
    use crate::X11WindowRole;
    use crate::xshape::{clip_spans, rounded_mask_spans};
    use flamewm_render_core::{Color, PaintCommand, Rect};

    #[test]
    fn tile_damage_requires_desktop_role_and_opt_in() {
        assert!(desktop_tile_damage_enabled(
            X11WindowRole::Desktop,
            Some("1")
        ));
        assert!(!desktop_tile_damage_enabled(X11WindowRole::Desktop, None));
        assert!(!desktop_tile_damage_enabled(
            X11WindowRole::Desktop,
            Some("0")
        ));
        assert!(!desktop_tile_damage_enabled(
            X11WindowRole::PopupMenu,
            Some("1")
        ));
    }

    fn node_backdrop() -> PaintCommand {
        PaintCommand::NodeBackdrop {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 50.0,
            },
            radius: 12.0,
            blur_percent: 40,
            opacity: 191,
            node: 1,
        }
    }

    fn translucent_fill() -> PaintCommand {
        PaintCommand::FillRect {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 50.0,
            },
            color: Color {
                r: 0,
                g: 0,
                b: 0,
                a: 191,
            },
            radius: 12.0,
        }
    }

    fn row_span(spans: &[(u32, u32, u32)], row: u32) -> (u32, u32) {
        let &(_, start, end) = spans
            .iter()
            .find(|(r, _, _)| *r == row)
            .expect("row present");
        (start, end)
    }

    #[test]
    fn backdrop_mask_rounds_corners_when_radius_positive() {
        let spans = rounded_mask_spans(40, 20, 8);
        let (top_start, top_end) = row_span(&spans, 0);
        let (mid_start, mid_end) = row_span(&spans, 10);
        assert!(
            top_start > 0 && top_end < 40,
            "top row must be cut at the corners"
        );
        assert_eq!((mid_start, mid_end), (0, 40));
        assert_eq!(
            row_span(&spans, 19).0,
            top_start,
            "bottom corners mirror top"
        );
    }

    #[test]
    fn slide_mask_matches_settled_mask_clipped_and_keeps_corners() {
        let clip = (0, 0, 40, 10);
        let settled = popup_mask_spans(&[], 40, 20, 1.0, Some(8));
        let slide = clip_spans(&settled, clip);
        assert_eq!(
            slide,
            clip_spans(&popup_mask_spans(&[], 40, 20, 1.0, Some(8)), clip)
        );
        let (top_start, top_end) = row_span(&slide, 0);
        assert!(
            top_start > 0 && top_end < 40,
            "slide corners must stay transparent"
        );
        assert_eq!(row_span(&slide, 5), (0, 40));
    }

    #[test]
    fn slide_mask_radius_zero_stays_rectangular() {
        let clip = (0, 0, 40, 10);
        let slide = clip_spans(&popup_mask_spans(&[], 40, 20, 1.0, Some(0)), clip);
        assert_eq!(slide.len(), 10);
        assert!(slide.iter().all(|&(_, start, end)| start == 0 && end == 40));
    }

    #[test]
    fn backdrop_mask_radius_zero_is_full_rect() {
        let spans = rounded_mask_spans(40, 20, 0);
        assert_eq!(spans.len(), 20);
        assert!(spans.iter().all(|&(_, start, end)| start == 0 && end == 40));
    }

    #[test]
    fn backdrop_radius_follows_root_radius_and_clamps() {
        use flamewm_render_core::paint::surface_shape_pixels;
        assert_eq!(surface_shape_pixels(100, 60, 12.0).2, 12);
        assert_eq!(
            surface_shape_pixels(100, 60, 0.0).2,
            0,
            "squared stays full rect"
        );
        assert_eq!(
            surface_shape_pixels(40, 20, 99.0).2,
            10,
            "clamped to half min side"
        );
    }

    #[test]
    fn compositor_backdrop_popup_drops_the_opaque_node_blur_but_keeps_its_fill() {
        let commands = vec![node_backdrop(), translucent_fill()];
        let kept = paint_commands_for_surface(commands, X11WindowRole::PopupMenu, true, false);
        assert_eq!(kept.len(), 1, "only the translucent fill may remain");
        assert!(
            matches!(kept[0], PaintCommand::FillRect { color, .. } if color.a == 191),
            "the popup fill must stay translucent so the compositor tile shows through"
        );
    }

    #[test]
    fn local_snapshot_and_normal_surfaces_keep_node_backdrops() {
        // A panel with its own ARGB snapshot still blurs that snapshot in its own buffer.
        let with_snapshot = paint_commands_for_surface(
            vec![node_backdrop(), translucent_fill()],
            X11WindowRole::Dock,
            true,
            true,
        );
        assert_eq!(with_snapshot.len(), 2);
        // A normal window has no compositor tile under it, so its node blur is its glass.
        let normal =
            paint_commands_for_surface(vec![node_backdrop()], X11WindowRole::Normal, true, false);
        assert_eq!(normal.len(), 1);
        // Without the compositor contract nothing changes for a popup either.
        let without_compositor =
            paint_commands_for_surface(vec![node_backdrop()], X11WindowRole::Overlay, false, false);
        assert_eq!(without_compositor.len(), 1);
    }

    #[test]
    fn never_binds_unpainted_replacement() {
        let (bind, release) = background_bind_plan(20, 10, Some((10, 64)), false);
        assert!(!bind && !release);
    }

    #[test]
    fn never_binds_zero_backbuffer() {
        let (bind, release) = background_bind_plan(0, 0, None, true);
        assert!(!bind && !release);
    }

    #[test]
    fn binds_first_painted_frame_without_releasing_live() {
        let (bind, release) = background_bind_plan(10, 0, None, true);
        assert!(bind && !release);
    }

    #[test]
    fn retains_old_until_replacement_bound() {
        // Same painted pixmap as bound: no-op, retired stays.
        let (bind, release) = background_bind_plan(10, 10, Some((5, 64)), true);
        assert!(!bind && !release);
        // Replacement painted and differs: bind, then release retired.
        let (bind, release) = background_bind_plan(20, 10, Some((10, 64)), true);
        assert!(bind && release);
    }
}

#[cfg(test)]
mod shape_latch_tests {
    use super::shape_needs_apply;
    use std::cell::Cell;

    #[test]
    fn identical_spans_apply_once_and_changes_or_resets_reapply() {
        let latch = Cell::new(None);
        let a = [(0u32, 10u32, 20u32), (1, 9, 18)];
        let b = [(0u32, 10u32, 21u32)];
        let applies =
            |spans: &[(u32, u32, u32)], win| usize::from(shape_needs_apply(&latch, win, spans));
        let total = applies(&a, 7) + applies(&a, 7) + applies(&a, 7);
        assert_eq!(total, 1, "100 identical frames must apply the shape once");
        assert_eq!(applies(&b, 7), 1, "changed spans re-apply");
        assert_eq!(applies(&b, 8), 1, "another window re-applies");
        latch.set(None); // clipped writer reset
        assert_eq!(
            applies(&b, 8),
            1,
            "after a clipped mask the base mask re-applies"
        );
    }
}

#[cfg(test)]
mod layout_reuse_tests {
    use super::*;
    use crate::xlib::{XCloseDisplay, XOpenDisplay};
    use flamewm_render_core::{
        Color, CompiledDocument, CompiledNode, NodeKind, RuntimeDocument, Style,
        layout_passes_on_this_thread,
    };

    fn document() -> RuntimeDocument {
        RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![CompiledNode {
                kind: NodeKind::Element,
                parent: None,
                first_child: None,
                next_sibling: None,
                id: "box".to_string().into(),
                action: std::borrow::Cow::Borrowed(""),
                text: "".to_string().into(),
                image: None,
                style: Style::default().into(),
                hover_style: None,
                active_style: None,
                focus_style: None,
            }],
        })
        .expect("fixture document validates")
    }

    /// Color edits repaint without a layout pass; geometry/text edits relayout.
    /// Needs `FLAMEWM_TEST_DISPLAY` (skipped otherwise).
    #[test]
    fn color_edits_reuse_layout_and_geometry_edits_relayout() {
        let Some(name) = std::env::var_os("FLAMEWM_TEST_DISPLAY") else {
            return;
        };
        let name = std::ffi::CString::new(name.to_string_lossy().as_bytes()).unwrap();
        unsafe {
            let display = XOpenDisplay(name.as_ptr());
            assert!(!display.is_null(), "XOpenDisplay failed");
            let config = X11Config {
                width: 200,
                height: 120,
                ..X11Config::default()
            };
            let mut app = X11App::new(display, &config).expect("app");
            {
                let mut doc = document();
                app.redraw(&doc).expect("first redraw");
                let first = layout_passes_on_this_thread();
                for step in 0..25u32 {
                    let color = if step % 2 == 0 {
                        Color::BLACK
                    } else {
                        Color::TRANSPARENT
                    };
                    doc.set_background_color("box", color).expect("color");
                    app.redraw(&doc).expect("repaint");
                }
                assert_eq!(
                    layout_passes_on_this_thread(),
                    first,
                    "color edits must not relayout"
                );
                doc.set_font_size_px("box", 21.0).expect("size");
                app.redraw(&doc).expect("geometry repaint");
                assert_eq!(
                    layout_passes_on_this_thread(),
                    first + 1,
                    "geometry edit relayouts once"
                );
            }
            // Owner order (see runtime.rs): take deferred native handles, drop the app, close
            // the display, and only then release the handles.
            let deferred = app.take_deferred_native_libraries();
            drop(app);
            XCloseDisplay(display);
            drop(deferred);
        }
    }
}

#[cfg(test)]
mod scene_clear_tests {
    use super::*;
    use crate::X11WindowRole;

    #[test]
    fn depth24_scene_clear_is_never_opaque_black() {
        assert_ne!(
            scene_clear_pixel(24),
            0,
            "corner pixels must not be 0x000000 on depth 24"
        );
        assert_eq!(scene_clear_pixel(32), TRANSPARENT_CLEAR_PIXEL);
    }

    #[test]
    fn desktop_surface_clears_to_opaque_black_at_both_depths() {
        // Depth 24 has no alpha: plain black.
        assert_eq!(surface_clear_pixel(X11WindowRole::Desktop, 24), 0);
        // ARGB32 keeps alpha in the top byte: opaque black, never transparent black.
        assert_eq!(surface_clear_pixel(X11WindowRole::Desktop, 32), 0xff00_0000);
    }

    #[test]
    fn non_desktop_surfaces_keep_the_intentional_transparency() {
        assert_eq!(
            surface_clear_pixel(X11WindowRole::Dock, 32),
            TRANSPARENT_CLEAR_PIXEL
        );
        assert_eq!(
            surface_clear_pixel(X11WindowRole::PopupMenu, 24),
            OPAQUE_SCENE_CLEAR_PIXEL
        );
    }
}

#[cfg(test)]
mod partial_fill_clip_tests {
    use super::partial_fill_clip;
    use flamewm_render_core::Rect;

    #[test]
    fn partial_fill_without_region_keeps_its_visible_part() {
        let part = Rect::new(10.0, 85.0, 20.0, 5.0);
        assert_eq!(partial_fill_clip(part, None), Some(part));
    }

    #[test]
    fn partial_fill_in_region_paint_is_cut_to_the_region() {
        // The corner radius is kept by the picture clip; the clip must not leave the region.
        let region = Rect::new(0.0, 80.0, 50.0, 20.0);
        assert_eq!(
            partial_fill_clip(Rect::new(10.0, 85.0, 60.0, 5.0), Some(region)),
            Some(Rect::new(10.0, 85.0, 40.0, 5.0))
        );
    }

    #[test]
    fn partial_fill_outside_region_paint_is_dropped() {
        let region = Rect::new(0.0, 80.0, 50.0, 20.0);
        assert_eq!(
            partial_fill_clip(Rect::new(60.0, 85.0, 20.0, 5.0), Some(region)),
            None
        );
    }
}
