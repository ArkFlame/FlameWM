//! Monitor actions for the X11 WM: move the active window between `RandR` outputs and move input
//! focus between outputs. Geometry policy lives in `flamewm_window_core::monitor` so the Wayland
//! backend can reuse it.

use super::*;

impl<C: Connection> Wm<'_, C> {
    /// Output the current action should start from: the active window's output, else primary.
    fn current_output_index(&self) -> Option<usize> {
        if let Some(client) = self.active
            && let Some(rect) = self.clients.get(&client).map(|state| state.outer)
            && let Some(index) = select_output_for_rect(&self.output_work_areas, rect)
        {
            return Some(index);
        }
        self.output_work_areas
            .iter()
            .position(|output| output.primary)
            .or_else(|| (!self.output_work_areas.is_empty()).then_some(0))
    }

    /// Moves the active window to the adjacent output, keeping its relative position and its
    /// workspace. Maximized and snapped clients are re-laid out in the target work area by
    /// `reconcile_work_area`, the same path a `RandR` topology change uses.
    pub(super) fn move_window_to_monitor(&mut self, step: MonitorStep) -> Result<(), ReplyError> {
        let Some(client) = self.active else {
            return Ok(());
        };
        let Some(from) = self.current_output_index() else {
            return Ok(());
        };
        let Some(to) = cycle_output_index(&self.output_work_areas, from, step) else {
            return Ok(());
        };
        let Some((outer, floating)) = self
            .clients
            .get(&client)
            .map(|state| (state.outer, state.is_floating()))
        else {
            return Ok(());
        };
        let moved = flamewm_window_core::monitor::relocate_to_work_area(
            to_core_rect(outer),
            to_core_rect(self.output_work_areas[from].work_area),
            to_core_rect(self.output_work_areas[to].work_area),
        );
        let moved = from_core_rect(moved);
        let source = self.output_work_areas[from].work_area;
        let target = self.output_work_areas[to].work_area;
        if let Some(state) = self.clients.get_mut(&client) {
            state.set_outer(moved);
            state.placement.current = RootRect::from_legacy(moved);
            if floating {
                state.placement.floating_restore = state.placement.current;
            } else {
                // Leaving maximize, snap or fullscreen returns to the saved rects. They sit on the
                // source output, so they follow the window; otherwise the window jumps back.
                state.placement.floating_restore =
                    relocate_saved_rect(state.placement.floating_restore, source, target);
            }
            if let Some(resume) = state.placement.resume.as_mut() {
                resume.rect = relocate_saved_rect(resume.rect, source, target);
            }
        }
        self.apply_frame_geometry(client)?;
        self.layout_input_children(client)?;
        self.paint_chrome(client)?;
        // The window now defines the origin of the next focus step, not an earlier recorded step.
        self.monitor_focus_cursor = None;
        self.reconcile_work_area()?;
        self.focus(client)?;
        self.mark_windows();
        Ok(())
    }

    /// Moves input focus to the adjacent output, focusing its most recently used visible window.
    /// With no such window, warps the pointer to the target work area as mango does on `focusmon`.
    pub(super) fn focus_monitor(&mut self, step: MonitorStep) -> Result<(), ReplyError> {
        let Some(from) = self.monitor_focus_origin() else {
            return Ok(());
        };
        let Some(to) = cycle_output_index(&self.output_work_areas, from, step) else {
            return Ok(());
        };
        let output = self.output_work_areas[to].output.clone();
        let target = self.output_work_areas[to].work_area;
        let candidate = self.mru.order().iter().copied().find(|&window| {
            self.clients.get(&window).is_some_and(|state| {
                state.kind == WindowKind::Normal
                    && !state.minimized
                    && state.visible_on(self.current_workspace)
                    && select_output_for_rect(&self.output_work_areas, state.outer) == Some(to)
            })
        });
        if let Some(window) = candidate {
            self.focus(window)?;
        } else {
            let x = target.x.saturating_add((target.width / 2) as i32);
            let y = target.y.saturating_add((target.height / 2) as i32);
            self.conn.warp_pointer(
                x11rb::NONE,
                self.screen().root,
                0,
                0,
                0,
                0,
                x.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            )?;
        }
        self.monitor_focus_cursor = Some((output, self.active));
        Ok(())
    }

    /// Output a focus step starts from: the output of the last step while focus has not moved since
    /// (an empty output takes no focus, so the active window still names the old output), else the
    /// output of the current action.
    fn monitor_focus_origin(&self) -> Option<usize> {
        if let Some((output, active)) = &self.monitor_focus_cursor
            && *active == self.active
            && let Some(index) = self
                .output_work_areas
                .iter()
                .position(|area| area.output == *output)
        {
            return Some(index);
        }
        self.current_output_index()
    }
}

/// Moves a saved placement rect from output `source` to output `target` the way the live window
/// moves: same offset from the work-area origin, kept fully inside the target.
fn relocate_saved_rect(rect: RootRect, source: Rect, target: Rect) -> RootRect {
    RootRect::from_legacy(from_core_rect(
        flamewm_window_core::monitor::relocate_to_work_area(
            to_core_rect(rect.to_legacy()),
            to_core_rect(source),
            to_core_rect(target),
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_rect_keeps_its_offset_on_the_target_output() {
        let source = Rect::new(0, 0, 1920, 1040);
        let target = Rect::new(1920, 0, 2560, 1000);
        let saved = RootRect::from_legacy(Rect::new(100, 50, 400, 300));
        assert_eq!(
            relocate_saved_rect(saved, source, target),
            RootRect::from_legacy(Rect::new(2020, 50, 400, 300)),
        );
    }

    #[test]
    fn saved_rect_is_fitted_when_the_target_is_smaller() {
        let source = Rect::new(0, 0, 2560, 1440);
        let target = Rect::new(2560, 0, 1280, 720);
        let saved = RootRect::from_legacy(Rect::new(2000, 1000, 400, 300));
        let moved = relocate_saved_rect(saved, source, target).to_legacy();
        assert!(moved.x >= target.x && moved.y >= target.y);
        assert!(moved.x + moved.width as i32 <= target.x + target.width as i32);
        assert!(moved.y + moved.height as i32 <= target.y + target.height as i32);
    }
}
