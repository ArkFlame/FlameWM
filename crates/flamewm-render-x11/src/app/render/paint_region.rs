use super::*;

/// Ordered X requests for one batched region repaint. The plan is pure so tests can verify clip
/// state and ordering without a display; `paint_regions` dispatches exactly this sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegionOp {
    SetClearColour,
    ResetGcClip,
    Fill(PixelRegion),
    SetClip(PixelRegion),
    RestoreBackdrop(PixelRegion),
    PaintCommands(PixelRegion),
    ResetDestinationClip,
    Copy(PixelRegion),
    Flush,
}

/// Which step of rect `index` failed. A failure truncates the plan before any copy or flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegionFailure {
    Clip(usize),
    Backdrop(usize),
    Commands(usize),
}

/// Up to this many regions the pairwise test is cheaper than sorting a copy.
const PAIRWISE_OVERLAP_MAX: usize = 32;

/// Whether any two non-empty regions share a pixel. Producers already emit disjoint strips
/// (`disjoint_union` in the span, tile and command-diff paths), so this is normally false; it
/// guards the dispatch boundary, where overlapping strips would clear, repaint and copy the
/// shared pixels twice — double-blending translucent commands, not just wasting the copy.
fn regions_overlap(regions: &[PixelRegion]) -> bool {
    if regions.len() <= PAIRWISE_OVERLAP_MAX {
        return regions_overlap_pairwise(regions);
    }
    // Sorted by top edge, a region can only meet the followers that start above its bottom.
    let mut sorted: Vec<PixelRegion> = regions.iter().copied().filter(|r| r.area() > 0).collect();
    sorted.sort_unstable_by_key(|r| r.y);
    sorted.iter().enumerate().any(|(index, region)| {
        let bottom = i64::from(region.y) + i64::from(region.height);
        sorted[index + 1..]
            .iter()
            .take_while(|other| i64::from(other.y) < bottom)
            .any(|other| region.intersects(*other))
    })
}

fn regions_overlap_pairwise(regions: &[PixelRegion]) -> bool {
    regions.iter().enumerate().any(|(index, region)| {
        region.area() > 0
            && regions[..index]
                .iter()
                .any(|other| other.area() > 0 && region.intersects(*other))
    })
}

/// Work cap for [`merge_adjacent_regions`]: the pairwise pass is O(n²), so above this many
/// rects the merge is skipped and the input is painted per-rect as before.
const MERGE_MAX_REGIONS: usize = 256;

/// Merge two disjoint regions only when their bounding box covers exactly the union of their
/// pixels (`bbox_area == area(a) + area(b)` with no shared pixel). Then the merged rect paints
/// the identical pixel set: the clear/backdrop fill covers the same pixels, the replayed command
/// set is the union of both command sets, and a command that paints a pixel of `a` cannot be
/// skipped because it also intersects `b`. Shared pixels are refused: painting them once instead
/// of twice would change a translucent result.
fn merge_pair(a: PixelRegion, b: PixelRegion) -> Option<PixelRegion> {
    if a.area() == 0 || b.area() == 0 {
        return None;
    }
    let (ax0, ay0) = (i64::from(a.x), i64::from(a.y));
    let (ax1, ay1) = (ax0 + i64::from(a.width), ay0 + i64::from(a.height));
    let (bx0, by0) = (i64::from(b.x), i64::from(b.y));
    let (bx1, by1) = (bx0 + i64::from(b.width), by0 + i64::from(b.height));
    // Overlap (positive intersection on both axes) would drop a second paint of the shared pixels.
    let shared_x = ax1.min(bx1) - ax0.max(bx0);
    let shared_y = ay1.min(by1) - ay0.max(by0);
    if shared_x > 0 && shared_y > 0 {
        return None;
    }
    let (x0, y0, x1, y1) = (ax0.min(bx0), ay0.min(by0), ax1.max(bx1), ay1.max(by1));
    let bbox_area = i128::from(x1 - x0) * i128::from(y1 - y0);
    let union_area = i128::from(a.area()) + i128::from(b.area());
    if bbox_area != union_area {
        // The bounding box adds pixels neither rect paints: merging would repaint them.
        return None;
    }
    Some(PixelRegion {
        x: i32::try_from(x0).ok()?,
        y: i32::try_from(y0).ok()?,
        width: u32::try_from(x1 - x0).ok()?,
        height: u32::try_from(y1 - y0).ok()?,
    })
}

/// Greedy single pass that folds each region into an earlier merged one when [`merge_pair`]
/// proves the pixels identical. `None` when nothing merged, so the caller keeps the original
/// slice without an allocation. Bounded by [`MERGE_MAX_REGIONS`].
fn merge_adjacent_regions(regions: &[PixelRegion]) -> Option<Vec<PixelRegion>> {
    if regions.len() < 2 || regions.len() > MERGE_MAX_REGIONS {
        return None;
    }
    // Allocated on the first proven merge. Until then the untouched input prefix already is the
    // output prefix, so a call that merges nothing allocates nothing.
    let mut out: Option<Vec<PixelRegion>> = None;
    'next: for (index, region) in regions.iter().copied().enumerate() {
        if let Some(slots) = out.as_mut() {
            for slot in slots.iter_mut() {
                if let Some(merged) = merge_pair(*slot, region) {
                    *slot = merged;
                    continue 'next;
                }
            }
            slots.push(region);
            continue;
        }
        // Nothing merged yet: scanning the input prefix is scanning the output prefix.
        let mut found = None;
        for (slot_index, slot) in regions[..index].iter().enumerate() {
            if let Some(merged) = merge_pair(*slot, region) {
                found = Some((slot_index, merged));
                break;
            }
        }
        let Some((slot_index, merged)) = found else {
            continue;
        };
        let mut buffer = Vec::with_capacity(regions.len());
        buffer.extend_from_slice(&regions[..index]);
        buffer[slot_index] = merged;
        out = Some(buffer);
    }
    out
}

/// Device bounds of every command, computed once per region repaint so each region replay only
/// intersects. `Some(None)` marks a command with no pixels, which always replays. `None` means a
/// command outside the region-paint subset.
fn region_command_bounds(
    commands: &[PaintCommand],
    viewport: (u32, u32),
    scale: f32,
) -> Option<Vec<Option<PixelRegion>>> {
    commands
        .iter()
        .map(|command| {
            if super::damage_plan::no_pixel_command(command) {
                Some(None)
            } else {
                super::damage_plan::command_bounds_at(command, viewport, scale).map(Some)
            }
        })
        .collect()
}

/// Whether a command with these cached bounds is left out of the replay of `region`.
fn culled(bounds: Option<PixelRegion>, region: PixelRegion) -> bool {
    bounds.is_some_and(|bounds| !bounds.intersects(region))
}

fn with_cleanup(mut ops: Vec<RegionOp>) -> Vec<RegionOp> {
    ops.push(RegionOp::ResetDestinationClip);
    ops.push(RegionOp::ResetGcClip);
    ops
}

/// Full success plan, or the attempted prefix plus clip cleanup for a failure. An empty `regions`
/// with a failure is the cleanup-only plan used after a failed dispatch. No variant has a copy
/// after a failure, and the destination clip is always reset before the first copy.
pub(crate) fn region_ops(
    regions: &[PixelRegion],
    failure: Option<RegionFailure>,
    flush: bool,
) -> Vec<RegionOp> {
    if regions.is_empty() {
        return match failure {
            Some(_) => with_cleanup(Vec::new()),
            None => Vec::new(),
        };
    }
    // Exact size of the success plan: 2 setup + N fills + 3N per-rect ops + 2 resets + N copies + flush.
    // Reserving it up front replaces the grow-and-copy steps a `vec!` plus extends would take per repaint.
    let mut ops = Vec::with_capacity(5 * regions.len() + 5);
    ops.extend([RegionOp::SetClearColour, RegionOp::ResetGcClip]);
    ops.extend(regions.iter().copied().map(RegionOp::Fill));
    for (index, region) in regions.iter().enumerate() {
        ops.push(RegionOp::SetClip(*region));
        if failure == Some(RegionFailure::Clip(index)) {
            return with_cleanup(ops);
        }
        ops.push(RegionOp::RestoreBackdrop(*region));
        if failure == Some(RegionFailure::Backdrop(index)) {
            return with_cleanup(ops);
        }
        ops.push(RegionOp::PaintCommands(*region));
        if failure == Some(RegionFailure::Commands(index)) {
            return with_cleanup(ops);
        }
    }
    ops.extend([RegionOp::ResetDestinationClip, RegionOp::ResetGcClip]);
    ops.extend(regions.iter().copied().map(RegionOp::Copy));
    if flush {
        ops.push(RegionOp::Flush);
    }
    ops
}

/// Converts a region to the X wire clip: intersected with the surface and the i16/u16 range before
/// the casts. `None` means the intersection is empty.
pub(crate) fn wire_clip_rect(region: PixelRegion, surface: (u32, u32)) -> Option<XRectangle> {
    const WIRE_MAX: i64 = i16::MAX as i64;
    let x0 = i64::from(region.x).max(0);
    let y0 = i64::from(region.y).max(0);
    let x1 = (i64::from(region.x) + i64::from(region.width))
        .min(i64::from(surface.0))
        .min(WIRE_MAX);
    let y1 = (i64::from(region.y) + i64::from(region.height))
        .min(i64::from(surface.1))
        .min(WIRE_MAX);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(XRectangle {
        x: x0 as i16,
        y: y0 as i16,
        width: (x1 - x0) as u16,
        height: (y1 - y0) as u16,
    })
}

impl X11App {
    /// Repaints only `regions` of the retained backbuffer, then copies each painted rect to the
    /// window by dispatching [`region_ops`]. Shared setup is issued once; a failure resets the clip
    /// and lets the caller fall back to a full repaint.
    pub(super) unsafe fn paint_regions(
        &mut self,
        regions: &[PixelRegion],
        document: &RuntimeDocument,
        scale: f32,
        flush: bool,
    ) -> Result<u64, String> {
        let _region_guard = flamewm_profiler::start("render.region");
        if regions.is_empty() {
            return Ok(0);
        }
        // Normalise only on proven overlap: the pairwise check is cheap next to the per-strip
        // full command replay below, and disjoint input (every current producer) borrows as-is.
        let disjoint;
        let regions = if regions_overlap(regions) {
            disjoint = super::damage_plan::disjoint_union(regions.to_vec());
            if disjoint.is_empty() {
                return Ok(0);
            }
            // disjoint_union bounds its work above the exact-strip cap and may
            // return overlapping input unchanged; never strip-paint overlaps.
            if regions_overlap(&disjoint) {
                return Err("region paint refused: overlapping regions above strip cap".to_string());
            }
            &disjoint
        } else {
            regions
        };
        // Coalesce exactly-adjacent rects so one clip/backdrop/command replay covers a run of
        // strips. `merge_pair` only merges when the bounding box covers the same pixels.
        let merged = merge_adjacent_regions(regions);
        let regions = merged.as_deref().unwrap_or(regions);
        // Defence in depth: the planner already refuses these, but a scaled region must never run on
        // the GPU whole-frame path or the tile plan, whose bounds are not device-exact.
        if scale != 1.0 && super::damage_plan::scaled_paint_path_active() {
            return Err("region paint refused on the scaled whole-frame path".to_string());
        }
        // Validate before touching the backbuffer: bailing out after the clear below would leave
        // the region blank, so an unsupported command must fall back with the pixels intact.
        let bounds = {
            let viewport = (self.width, self.height);
            let cached = self
                .cached_paint
                .as_ref()
                .ok_or("region paint has no cached scene")?;
            // A scaled region without the global opt-in may not cut a glyph: the planner admits it
            // only when no text intersects, and this re-check fails closed if a caller bypasses it.
            if regions.iter().any(|region| {
                !super::damage_plan::region_scale_exact(
                    cached.commands.as_slice(),
                    *region,
                    viewport,
                    scale,
                )
            }) {
                return Err("region paint refused at this scale".to_string());
            }
            let bounds = region_command_bounds(cached.commands.as_slice(), viewport, scale)
                .ok_or("unsupported command in region paint")?;
            // A node backdrop replays the blur the last full paint stored. Without that entry the
            // region cannot be painted exactly, so it falls back to Full before the backbuffer is touched.
            let uncached_blur = cached.commands.iter().any(|command| match command {
                PaintCommand::NodeBackdrop {
                    rect,
                    radius,
                    blur_percent,
                    opacity,
                    node,
                } => {
                    let device = super::surface_backdrop::node_device_rect(*rect, scale);
                    let radius = (*radius * scale).round().max(0.0) as u32;
                    self.node_backdrop_cache_key(device, radius, *blur_percent, *opacity)
                        .is_some_and(|(_, key)| self.node_backdrops.cached(*node, key).is_none())
                }
                _ => false,
            });
            if uncached_blur {
                return Err("node backdrop has no cached blur".to_string());
            }
            bounds
        };
        if self.xrender.is_none() {
            return Err("region paint needs the XRender backend".to_string());
        }
        let mut visits = 0u64;
        let mut completed = 0usize;
        let mut failure = None;
        for op in region_ops(regions, None, flush) {
            match op {
                RegionOp::SetClearColour => unsafe {
                    XSetForeground(
                        self.display,
                        self.gc,
                        surface_clear_pixel(self.role, self.depth),
                    );
                },
                RegionOp::ResetGcClip => self.reset_gc_clip(),
                RegionOp::Fill(region) => unsafe {
                    XFillRectangle(
                        self.display,
                        self.backbuffer,
                        self.gc,
                        region.x,
                        region.y,
                        region.width,
                        region.height,
                    );
                },
                RegionOp::SetClip(region) => {
                    // An empty intersection becomes a zero-area clip, so nothing paints under it
                    // and the next commands cannot inherit the previous rect's clip.
                    let clip =
                        wire_clip_rect(region, (self.width, self.height)).unwrap_or(XRectangle {
                            x: 0,
                            y: 0,
                            width: 0,
                            height: 0,
                        });
                    let step = match self.xrender.as_mut() {
                        Some(xrender) => unsafe { xrender.set_destination_clip(clip) },
                        None => Err("region paint needs the XRender backend".to_string()),
                    };
                    if let Err(error) = step {
                        failure = Some((error, RegionFailure::Clip(completed)));
                        break;
                    }
                }
                RegionOp::RestoreBackdrop(region) => {
                    if let Err(error) = unsafe { self.paint_surface_backdrop_in(Some(region)) } {
                        failure = Some((error, RegionFailure::Backdrop(completed)));
                        break;
                    }
                }
                RegionOp::PaintCommands(region) => {
                    self.region_text_clip = Some(region);
                    let result =
                        unsafe { self.paint_region_commands(region, &bounds, document, scale) };
                    self.region_text_clip = None;
                    match result {
                        Ok(count) => {
                            visits += count;
                            completed += 1;
                        }
                        Err(error) => {
                            failure = Some((error, RegionFailure::Commands(completed)));
                            break;
                        }
                    }
                }
                RegionOp::ResetDestinationClip => {
                    if let Err(error) = self.reset_destination_clip() {
                        self.reset_gc_clip();
                        return Err(error);
                    }
                }
                RegionOp::Copy(region) => unsafe {
                    let _copy_guard = flamewm_profiler::start("render.copy");
                    XCopyArea(
                        self.display,
                        self.backbuffer,
                        self.window,
                        self.gc,
                        region.x,
                        region.y,
                        region.width,
                        region.height,
                        region.x,
                        region.y,
                    );
                },
                RegionOp::Flush => unsafe {
                    XFlush(self.display);
                },
            }
        }
        if let Some((error, stage)) = failure {
            for op in region_ops(&[], Some(stage), false) {
                match op {
                    RegionOp::ResetDestinationClip => {
                        let _ = self.reset_destination_clip();
                    }
                    RegionOp::ResetGcClip => self.reset_gc_clip(),
                    _ => {}
                }
            }
            return Err(error);
        }
        Ok(visits)
    }

    pub(super) unsafe fn paint_region_commands(
        &mut self,
        region: PixelRegion,
        bounds: &[Option<PixelRegion>],
        document: &RuntimeDocument,
        scale: f32,
    ) -> Result<u64, String> {
        let Some(cached) = self.cached_paint.as_ref() else {
            return Err("paint_region has no cached paint".to_owned());
        };
        // `bounds` was built from these commands by `paint_regions`, one entry per command.
        let count = cached.commands.len().min(bounds.len());
        // One base pointer for the whole loop: `retained_command` re-opened the cache for every
        // command, and `paint` never replaces it.
        let commands = cached.commands.as_ptr();
        // Each region replay also starts from the document root, and `region_ops` resets the GC
        // clip before the first `PaintCommands`. Drop entries a failed earlier replay left behind
        // (its `?` skipped the matching `PopClip`), which would clip this region to a stale rect.
        self.clip_stack.clear();
        let mut visits = 0u64;
        for (index, &bound) in bounds.iter().enumerate().take(count) {
            // SAFETY: index is below the cached count; `paint` does not replace the cache.
            let command = unsafe { &*commands.add(index) };
            // Commands that write no pixels (clips, the scrollbar track) have no bounds and always
            // replay, so the clip stack and ordering match the Full path.
            if culled(bound, region) {
                continue;
            }
            visits += 1;
            if let PaintCommand::NodeBackdrop {
                rect,
                radius,
                blur_percent,
                opacity,
                node,
            } = command
            {
                // Replays the cached blur; the destination clip set for this region confines the blit.
                let device = super::surface_backdrop::node_device_rect(*rect, scale);
                let radius = (*radius * scale).round().max(0.0) as u32;
                // SAFETY: same initialized resources as the Full path.
                unsafe {
                    self.paint_node_backdrop_cached(*node, device, radius, *blur_percent, *opacity)?
                };
                continue;
            }
            // The GC fallbacks have no picture clip, so they could write outside the region.
            let needs_xft = matches!(
                command,
                PaintCommand::Text { .. } | PaintCommand::TextShadow { .. }
            );
            if needs_xft {
                self.ensure_xft();
            }
            if needs_xft && self.xft.is_none() {
                return Err("region text needs the Xft backend".to_string());
            }
            if matches!(
                command,
                PaintCommand::Image { .. } | PaintCommand::TextShadow { .. }
            ) && self.xrender.is_none()
            {
                return Err("region image needs the XRender backend".to_string());
            }
            // SAFETY: same initialized resources as the Full path.
            unsafe { self.paint(command, document, scale)? };
        }
        Ok(visits)
    }
}

#[cfg(test)]
mod tests {
    use super::{PixelRegion, RegionFailure, RegionOp, region_ops, wire_clip_rect};

    /// Valid in-surface input is unchanged; off-surface, negative, empty and beyond-i16 input is
    /// clipped or rejected before any `as i16`/`as u16` cast can wrap.
    #[test]
    fn wire_clip_rect_intersects_surface_and_wire_range() {
        let rect = |x, y, width, height| PixelRegion {
            x,
            y,
            width,
            height,
        };
        let out = |r| wire_clip_rect(r, (100, 50)).map(|c| (c.x, c.y, c.width, c.height));
        assert_eq!(out(rect(10, 5, 20, 10)), Some((10, 5, 20, 10)));
        assert_eq!(out(rect(-5, -3, 20, 10)), Some((0, 0, 15, 7)));
        assert_eq!(out(rect(90, 40, 50, 50)), Some((90, 40, 10, 10)));
        assert_eq!(out(rect(100, 0, 10, 10)), None);
        assert_eq!(out(rect(0, 0, 0, 10)), None);
        assert_eq!(out(rect(-40, 0, 20, 10)), None);
        assert_eq!(out(rect(40_000, 0, 10, 10)), None);
        assert_eq!(
            wire_clip_rect(rect(0, 0, u32::MAX, 10), (u32::MAX, 10)).map(|c| (c.x, c.width)),
            Some((0, i16::MAX as u16))
        );
    }

    fn rects() -> [PixelRegion; 2] {
        let region = |x| PixelRegion {
            x,
            y: 0,
            width: 8,
            height: 8,
        };
        [region(0), region(16)]
    }

    /// The plan, not source text, proves the shared setup happens once, each rect is clipped before
    /// its backdrop and commands, and the destination clip is reset before any copy or flush.
    #[test]
    fn batched_ops_reset_the_clip_before_copies() {
        let [a, b] = rects();
        let ops = region_ops(&[a, b], None, true);
        assert_eq!(ops[0], RegionOp::SetClearColour);
        assert_eq!(ops[1], RegionOp::ResetGcClip);
        assert_eq!(
            ops.iter()
                .filter(|op| **op == RegionOp::SetClearColour)
                .count(),
            1
        );
        assert_eq!(
            ops.iter()
                .filter(|op| matches!(op, RegionOp::Fill(_)))
                .count(),
            2
        );
        let clip = ops
            .iter()
            .position(|op| matches!(op, RegionOp::SetClip(_)))
            .expect("per-rect clip");
        let backdrop = ops
            .iter()
            .position(|op| matches!(op, RegionOp::RestoreBackdrop(_)))
            .expect("backdrop restore");
        let commands = ops
            .iter()
            .position(|op| matches!(op, RegionOp::PaintCommands(_)))
            .expect("command replay");
        let reset = ops
            .iter()
            .position(|op| *op == RegionOp::ResetDestinationClip)
            .expect("clip reset");
        let copy = ops
            .iter()
            .position(|op| matches!(op, RegionOp::Copy(_)))
            .expect("copy");
        assert!(clip < backdrop && backdrop < commands && commands < reset && reset < copy);
        assert_eq!(
            ops.iter()
                .filter(|op| matches!(op, RegionOp::Copy(_)))
                .count(),
            2
        );
        assert_eq!(ops.last(), Some(&RegionOp::Flush));
        // The second rect gets its own clip before its backdrop; no reset between the two paints.
        assert_eq!(
            ops.iter()
                .filter(|op| **op == RegionOp::ResetDestinationClip)
                .count(),
            1
        );
    }

    /// A failed paint pass truncates before copies and appends clip cleanup; the caller then falls
    /// back to a full repaint, so a partial backbuffer is never presented.
    #[test]
    fn failed_region_ops_never_copy_and_reset_the_clip() {
        let [a, b] = rects();
        let ops = region_ops(&[a, b], Some(RegionFailure::Commands(1)), true);
        assert!(
            ops.iter()
                .all(|op| !matches!(op, RegionOp::Copy(_) | RegionOp::Flush))
        );
        assert_eq!(
            ops.iter()
                .filter(|op| matches!(op, RegionOp::PaintCommands(_)))
                .count(),
            2,
            "the failing attempt is still present in the plan"
        );
        assert_eq!(
            ops[ops.len() - 2..],
            [RegionOp::ResetDestinationClip, RegionOp::ResetGcClip]
        );
        assert_eq!(
            region_ops(&[], Some(RegionFailure::Clip(0)), false),
            vec![RegionOp::ResetDestinationClip, RegionOp::ResetGcClip]
        );
    }
}

#[cfg(test)]
mod bench_region;
