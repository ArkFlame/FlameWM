use super::*;

/// Destination clip covering the whole window at `width` x `height` device pixels.
pub(crate) fn window_clip_rect(width: u32, height: u32) -> XRectangle {
    XRectangle {
        x: 0,
        y: 0,
        // X clip extents are CARD16: a wider surface clips at the wire limit instead of wrapping.
        width: width.min(u32::from(u16::MAX)) as u16,
        height: height.min(u32::from(u16::MAX)) as u16,
    }
}

/// Ordered phases of a full repaint. Pure so the clip-reset-before-fill invariant can be tested
/// without a display; `paint_full` dispatches exactly this plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FullPaintStep {
    ResetClip,
    GpuOrClear,
    PaintCommands,
    FinishBackdrops,
    Present,
}

/// The clip is restored before either the GPU attempt or the XRender clear/paint path.
pub(crate) fn full_paint_steps() -> [FullPaintStep; 5] {
    [
        FullPaintStep::ResetClip,
        FullPaintStep::GpuOrClear,
        FullPaintStep::PaintCommands,
        FullPaintStep::FinishBackdrops,
        FullPaintStep::Present,
    ]
}

/// Whether the first retained command is an opaque, square fill that covers the whole surface.
///
/// The XRender path clears the backbuffer and lays the surface backdrop over it before the
/// command list runs. When the first command already overwrites every pixel opaquely, both are
/// invisible in the final frame: the clear and the backdrop only feed pixels that this fill
/// replaces. Later translucent commands blend over the opaque fill either way, so the result is
/// pixel-identical. Clips can narrow the fill, so a clipped frame keeps the clear.
pub(crate) fn first_command_covers_surface(
    commands: &[PaintCommand],
    width: u32,
    height: u32,
    scale: f32,
    clipped: bool,
) -> bool {
    if clipped {
        return false;
    }
    let Some(PaintCommand::FillRect {
        rect,
        color,
        radius,
    }) = commands.first()
    else {
        return false;
    };
    if color.a != 255 || *radius != 0.0 {
        return false;
    }
    let rect = scale_rect(*rect, scale);
    // Exact-coverage proof without rounding, so no fractional edge is trusted to round into
    // coverage. The XRender path composites the fill as an integer rect: `xrender_aa::
    // fill_rounded_rect` rounds the origin and size to the nearest integer and, at radius 0,
    // forwards them to `XRenderBackend::fill_rounded_rect` -> `fill_rect` -> `composite_fill`,
    // a plain (un-antialiased) PictOpOver of that integer rect. Requiring the *unrounded*
    // geometric rect to cover the surface is conservative under that rounding: `x <= 0`
    // implies `round(x) <= 0`, and `x + w >= width` implies `round(x) + round(w) >= width`
    // because each rounded edge moves by at most 0.5 (for the right edge, strictly less than
    // 0.5 when the width is non-negative, which coverage forces), so the integer sum is at
    // least `width`. A fractional origin alone (for example x = 0.4) is therefore never
    // treated as covering.
    rect.x <= 0.0
        && rect.y <= 0.0
        && rect.x + rect.width >= width as f32
        && rect.y + rect.height >= height as f32
}

impl X11App {
    /// Restores the XRender destination clip to the whole current window. A region paint narrows the
    /// clip to its own rect and resets it to the window extent of that moment; after a grow that extent
    /// is stale, and XRender fills stop at it while Xft text does not. Every frame that fills through
    /// XRender must start from the current window.
    pub(crate) fn reset_destination_clip(&mut self) -> Result<(), String> {
        let clip = window_clip_rect(self.width, self.height);
        match self.xrender.as_mut() {
            Some(xrender) => unsafe { xrender.set_destination_clip(clip) },
            None => Ok(()),
        }
    }

    /// Whole-frame repaint and the only caller of the full-copy `present_scene` (phases at
    /// lines 82 and 113). Entry here means `redraw` already decided against the region path;
    /// this function receives no region or strips and the previous command list was consumed
    /// by the planner, so it cannot narrow the copy itself. Proven triggers, from `redraw`
    /// (`render.rs`) and `plan_region_paint`/`plan_damage_paint` (`damage_plan.rs`):
    ///
    /// - Plan is `Full`: viewport or scale changed, backdrop/clip or surface-backdrop change,
    ///   a latched Full (`region_force_full`: Expose, resize, region-paint error, scrub),
    ///   invalid base, no previous commands, or a diff with no bounded region
    ///   (`Changed(None)`: unbounded or unsupported command). A hover-only frame with a
    ///   bounded diff and a valid base does not take this path.
    /// - Plan is `Region` but the paint plan chose `Full`: exact changed area over half the
    ///   viewport or the cost strategy chose `Full`. Interaction-only frames with non-empty
    ///   exact strips bypass the cost model, so this needs empty strips (diff unbounded at
    ///   strip level) plus a large or costly bounding region.
    /// - Region paint failed: the fallback here repaints the whole frame.
    /// - Paranoid damage mode (`FLAMEWM_PARANOID_DAMAGE=1`): region frame kept, then this
    ///   full repaint is presented for comparison. Debug-only.
    /// - The hover-retest second paint in `redraw_if_dirty` runs with `skip_eligible`
    ///   cleared, so it is not interaction-only; without the region-paint opt-in its plan
    ///   is `Full` (`region_disabled`). That frame intentionally cannot skip.
    ///
    /// Expose recovery enters through the latched-Full trigger above and is unchanged.
    pub(super) unsafe fn paint_full(
        &mut self,
        document: &RuntimeDocument,
        scale: f32,
    ) -> Result<u64, String> {
        let result = unsafe { self.paint_full_phases(document, scale) };
        // The planner's backdrop proof covers this paint only.
        self.node_backdrops.reuse = false;
        if result.is_err() {
            // A Full paint that stopped early never reached `finish_node_backdrops`, so its node marks
            // and entries are unvouched. Drop them all: a region replay must not reuse a blur that no
            // finished frame produced.
            self.clear_node_backdrops();
        }
        result
    }

    unsafe fn paint_full_phases(
        &mut self,
        document: &RuntimeDocument,
        scale: f32,
    ) -> Result<u64, String> {
        let mut count = 0usize;
        for step in full_paint_steps() {
            match step {
                FullPaintStep::ResetClip => self.reset_destination_clip()?,
                FullPaintStep::GpuOrClear => {
                    // Counts every whole-frame attempt; the `render.clear` count is the XRender frames.
                    let gpu = {
                        let _gpu_guard = flamewm_profiler::start("render.gpu_frame");
                        unsafe { self.paint_full_gpu(document, scale) }
                    };
                    if let Some(gpu_count) = gpu {
                        // The whole-frame painter never runs `FinishBackdrops` and never refreshes node
                        // blurs, so any retained entry would describe an earlier scene. Drop them.
                        self.clear_node_backdrops();
                        unsafe { self.present_scene()? };
                        return Ok(gpu_count);
                    }
                    let commands: &[PaintCommand] = self
                        .cached_paint
                        .as_ref()
                        .map_or(&[], |cached| cached.commands.as_slice());
                    let covered = self.xrender.is_some()
                        && first_command_covers_surface(
                            commands,
                            self.width,
                            self.height,
                            scale,
                            self.region_text_clip.is_some() || !self.clip_stack.is_empty(),
                        );
                    if covered {
                        // The first command paints every pixel opaquely, so the clear and the
                        // surface backdrop are overwritten before anything can observe them.
                        self.reset_gc_clip();
                    } else {
                        let _clear_guard = flamewm_profiler::start("render.clear");
                        self.clear_scene()?;
                        unsafe { self.paint_surface_backdrop()? };
                    }
                }
                FullPaintStep::PaintCommands => {
                    // Borrow retained commands by index: build fresh only when cache
                    // invalid; single coverage/shape per frame; no clone path.
                    let Some(cached) = self.cached_paint.as_ref() else {
                        return Err("paint_full has no cached paint".to_owned());
                    };
                    count = cached.commands.len();
                    // One base pointer for the whole loop: `retained_command` re-opened the cache
                    // for every command, and `paint` never replaces it.
                    let commands = cached.commands.as_ptr();
                    // Every frame replays the whole list from the document root, so the frame
                    // starts with no clip. Clearing here drops the entries a failed earlier frame
                    // left behind (a `?` below skips its `PopClip`), which otherwise clip every
                    // later frame to a stale rect.
                    self.clip_stack.clear();
                    {
                        let _draw_guard = flamewm_profiler::start("render.draw");
                        unsafe { self.prefetch_text_shadow_masks(count, document, scale) };
                        for index in 0..count {
                            // SAFETY: index is below the cached count; `paint` does not replace it.
                            let command = unsafe { &*commands.add(index) };
                            // SAFETY: redraw is entered only with initialized X11 resources.
                            unsafe { self.paint(command, document, scale)? };
                        }
                    }
                }
                FullPaintStep::FinishBackdrops => self.finish_node_backdrops(),
                FullPaintStep::Present => unsafe { self.present_scene()? },
            }
        }
        Ok(count as u64)
    }

    /// Pointer to retained command `index`, so painting can borrow `self` mutably. Valid
    /// while the paint cache is not replaced, which `paint` never does. `None` when no
    /// paint cache is installed; callers skip the command instead of aborting the frame.
    pub(super) fn retained_command(&self, index: usize) -> Option<*const PaintCommand> {
        let base = self.cached_paint.as_ref()?.commands.as_ptr();
        // SAFETY: callers pass `index` below the cached command count.
        Some(unsafe { base.add(index) })
    }

    /// Full relayout and repaint for a window size change or Expose. A retained scene can
    /// predate the new size or the document state the resize hand-off just applied.
    #[allow(dead_code)]
    pub(crate) unsafe fn repaint_full(
        &mut self,
        document: &mut RuntimeDocument,
    ) -> Result<(), String> {
        self.mark_full();
        unsafe { self.redraw_if_dirty(document)? };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::paint_region::{RegionFailure, RegionOp, region_ops};
    use super::{FullPaintStep, PixelRegion, full_paint_steps, window_clip_rect};

    #[test]
    fn destination_clip_covers_the_grown_window_not_the_region_extent() {
        // Regression: a region paint at the old 1250x726 left the XRender clip there; a grown
        // 1594x820 window must still be filled to its full extent.
        let grown = window_clip_rect(1594, 820);
        assert_eq!((grown.x, grown.y), (0, 0));
        assert_eq!((grown.width, grown.height), (1594, 820));
    }

    /// The ordered plan, not source text, proves the clip is reset before the GPU/XRender fill and
    /// that region cleanup uses the same reset owner before any copy.
    #[test]
    fn full_paint_plan_resets_the_clip_before_any_fill() {
        let steps = full_paint_steps();
        assert_eq!(steps[0], FullPaintStep::ResetClip);
        assert_eq!(
            steps
                .iter()
                .filter(|step| **step == FullPaintStep::ResetClip)
                .count(),
            1
        );
        let fill = steps
            .iter()
            .position(|step| *step == FullPaintStep::GpuOrClear)
            .expect("GPU or XRender fill phase");
        assert_eq!(fill, 1, "clip reset must precede the first fill");
        let cleanup = region_ops(&[], Some(RegionFailure::Clip(0)), false);
        assert!(cleanup.contains(&RegionOp::ResetDestinationClip));
        let region = region_ops(
            &[PixelRegion {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }],
            None,
            true,
        );
        let reset = region
            .iter()
            .position(|op| *op == RegionOp::ResetDestinationClip)
            .expect("region clip reset");
        let copy = region
            .iter()
            .position(|op| matches!(op, RegionOp::Copy(_)))
            .expect("region copy");
        assert!(reset < copy);
    }
}
