use super::scroll::is_scroll_container;
use super::*;
use flamewm_render_core::{LayoutChange, ScrollDelta, reveal_delta};

impl X11App {
    /// Mark damage without painting: merged (max coverage) latch consumed
    /// by `redraw_if_dirty`. Returns false when damage is empty.
    pub(crate) fn mark_dirty(&mut self, damage: SurfaceDamage) {
        self.pending_damage = self.pending_damage.merge(damage);
    }

    pub(crate) fn mark_full(&mut self) {
        self.pending_damage = SurfaceDamage::Full;
    }

    /// Input handled: repaint through the planner. Unlike `mark_full`, this does not latch a
    /// Full repaint, because the command diff bounds what the input changed.
    pub(crate) fn mark_input_repaint(&mut self) {
        self.input_repaint = true;
    }

    /// Mirrors the document's keyboard focus into the interaction state. A change repaints
    /// through the input path, so only the focus ring's damage region is redrawn.
    pub(crate) fn sync_keyboard_focus(&mut self, document: &mut RuntimeDocument) {
        if document.focus() != self.interaction.focus {
            self.interaction.focus = document.focus();
            if self.reveal_focus(document) {
                // A scroll moves every node in the container, so the focus ring's region alone is stale.
                self.mark_full();
            }
            self.mark_input_repaint();
        }
    }

    /// Scrolls each scroll container between the focused node and the root just enough to show
    /// it, so keyboard focus never lands on a clipped row. Each container's applied scroll moves
    /// the node by the same amount for the containers above it.
    /// Returns whether any container scrolled.
    fn reveal_focus(&self, document: &mut RuntimeDocument) -> bool {
        let (Some(focus), Some(layout)) = (self.interaction.focus, self.layout.as_ref()) else {
            return false;
        };
        let mut scrolled = false;
        let mut node = layout.boxes[focus as usize].rect;
        let mut ancestor = document.compiled().nodes[focus as usize].parent;
        while let Some(index) = ancestor {
            if is_scroll_container(document, index, self.interaction) {
                let (dx, dy) = reveal_delta(layout.boxes[index as usize].rect, node);
                if dx != 0.0 || dy != 0.0 {
                    let before = document.scroll_offset(index);
                    let metrics = layout.metrics_for(index, before);
                    let after = document.apply_scroll_delta(
                        index,
                        ScrollDelta { dx, dy },
                        (metrics.max_x, metrics.max_y),
                    );
                    scrolled |=
                        after.offset_x != before.offset_x || after.offset_y != before.offset_y;
                    node.x -= after.offset_x - before.offset_x;
                    node.y -= after.offset_y - before.offset_y;
                }
            }
            ancestor = document.compiled().nodes[index as usize].parent;
        }
        scrolled
    }

    /// Whether a paint may wait while the window is fully obscured by the server. Only the safe
    /// subset gates: a window that has already painted once (the first map paint always runs), no
    /// settled size hand-off in flight, and no override-redirect popup or overlay. Only
    /// `VisibilityNotify` drives the gate: `_NET_WM_STATE_HIDDEN` is not selected for normal windows
    /// (no PropertyChangeMask), so a flag read from it could stay stale and freeze a visible window.
    /// The uncover path (`VisibilityNotify` no longer fully obscured, or an Expose) clears the flag
    /// and latches a Full repaint, so the gated damage is never dropped.
    pub(crate) fn paint_gated_by_visibility(&self) -> bool {
        let covered = self.visibility_fully_obscured;
        let overlay_role = matches!(
            self.role,
            crate::config::X11WindowRole::PopupMenu
                | crate::config::X11WindowRole::DropdownMenu
                | crate::config::X11WindowRole::Overlay
        );
        covered
            && self.cached_paint.is_some()
            && self.pending_window_resize.is_none()
            && !overlay_role
    }

    /// Paint only when damage is latched or the document mark moved
    /// past the retained cache; otherwise skip the frame.
    pub(crate) unsafe fn redraw_if_dirty(
        &mut self,
        document: &mut RuntimeDocument,
    ) -> Result<bool, String> {
        let doc_damage = document.take_damage();
        // Only an explicit full request (mark_full: Expose, resize, backdrop deadline) latches a
        // Full repaint. Document edits report Full damage too, but the command diff in the
        // planner bounds them, so they must not disable the region path.
        let explicit_full = matches!(self.pending_damage, SurfaceDamage::Full);
        self.pending_damage = self.pending_damage.merge(doc_damage);
        // Region damage is exact damage: hand it to the same planner as Expose, which proves the
        // retained base and the unchanged scene and otherwise falls back to Full. Full damage stays
        // on the Full path through `explicit_full` above. The planner consumes it with the Expose
        // latch; `pending_damage` is still cleared below as before.
        if matches!(
            self.pending_damage,
            SurfaceDamage::Region(_) | SurfaceDamage::Regions(_)
        ) {
            self.pending_expose = Some(
                self.pending_expose
                    .unwrap_or(SurfaceDamage::None)
                    .merge(self.pending_damage),
            );
        }
        let input = std::mem::take(&mut self.input_repaint);
        // Paint staleness follows the canonical change mark: any tracked change (paint-only
        // included) invalidates the retained paint, while an unchanged mark may reuse it.
        // Font-only changes classify as Structure here even when the revision did not move, a
        // conservative repaint the old revision equality skipped.
        let stale = self
            .cached_paint
            .as_ref()
            .is_none_or(|cached| document.change_since(cached.mark) != LayoutChange::Unchanged);
        if self.pending_damage.is_empty() && !stale && !input {
            return Ok(false);
        }
        if self.paint_gated_by_visibility() {
            // Covered or hidden: skip the paint but keep every latch (pending damage, the Full
            // request, the stale mark and the input flag). The uncover handler in
            // event_loop.rs marks Full, so the next paint after uncover repaints the whole scene.
            self.input_repaint = input;
            return Ok(false);
        }
        if explicit_full {
            self.region_force_full = true;
        }
        // Skipping an unchanged scene is only allowed when input was the sole cause. A document
        // mark change or latched damage always repaints: the command list can compare equal while
        // the pixels behind a retained asset changed.
        let input_only = input && !stale && !explicit_full && self.pending_damage.is_empty();
        self.skip_eligible = input_only;
        let retest = hover_retest_due(input_only, self.pointer_pos.is_some());
        self.pending_damage = SurfaceDamage::None;
        unsafe { self.redraw(document)? };
        // Relayout, scroll, popup or document changes move the items under a still pointer.
        // The redraw above has the new layout, so re-test the last pointer position once. If the
        // hovered node changed, repaint once more with it. That second paint does not re-test,
        // so a hover change cannot start a paint loop.
        if retest && self.retest_hover_after_paint(document) {
            self.skip_eligible = false;
            unsafe { self.redraw(document)? };
        }
        Ok(true)
    }

    /// Hit-tests the retained pointer position against the freshly laid-out scene. Updates the
    /// hovered node and cursor; returns true only when the hovered node changed.
    pub(crate) fn retest_hover_after_paint(&mut self, document: &RuntimeDocument) -> bool {
        let Some((x, y)) = self.pointer_pos else {
            return false;
        };
        let hover = self.hit_test(document, x as f32, y as f32);
        if hover == self.interaction.hover {
            return false;
        }
        // The owners never saw this move: queue its leave/enter for the event loop, which holds
        // the action callback and delivers it once per change (no re-test, no polling).
        let change = flamewm_render_core::hover::hover_transition(self.interaction.hover, hover);
        self.interaction.hover = hover;
        self.update_cursor(document, hover);
        self.pending_hover = self.pending_hover.then(change);
        true
    }

    /// Depth-aware scene clear: transparent ARGB for ordinary surfaces, opaque black for the desktop.
    pub(crate) fn clear_scene(&mut self) -> Result<(), String> {
        // Depth-32 ARGB scene: pixel 0 == 0x00000000 transparent clear.
        // Depth-24 has no alpha: 0x00000000 would be opaque black under the panel corners.
        // The desktop is the exception: it is the bottom layer, so it clears to opaque black and
        // can never expose the root window (whose default background can be white).
        let clear = surface_clear_pixel(self.role, self.depth);
        unsafe { XSetForeground(self.display, self.gc, clear) };
        self.reset_gc_clip();
        unsafe {
            XFillRectangle(
                self.display,
                self.backbuffer,
                self.gc,
                0,
                0,
                self.width,
                self.height,
            )
        };
        Ok(())
    }
}

/// A repaint not caused by pointer input alone (layout, scroll, popup, document or damage) may
/// have moved the item under a resting pointer, so hover needs one re-test. An input-only repaint
/// (a hover change itself) never re-tests, which keeps the loop bounded.
pub(crate) fn hover_retest_due(input_only: bool, has_pointer: bool) -> bool {
    has_pointer && !input_only
}

#[cfg(test)]
mod hover_retest_tests {
    use super::hover_retest_due;

    #[test]
    fn no_retest_without_a_pointer_inside_the_window() {
        assert!(!hover_retest_due(false, false));
        assert!(!hover_retest_due(true, false));
    }

    #[test]
    fn relayout_or_scroll_repaint_with_a_resting_pointer_retests_once() {
        assert!(hover_retest_due(false, true));
    }

    #[test]
    fn input_only_repaint_never_retests_so_hover_changes_cannot_loop() {
        assert!(!hover_retest_due(true, true));
    }
}
