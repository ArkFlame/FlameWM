//! Output and work-area bookkeeping for the Wm.
use super::*;
use flamewm_window_core::dock_reserve::{ReserveEdge, cut_dock, dock_reserve_uncovered_by_struts};
use flamewm_window_core::strut::sanitize_strut;

/// Cuts the Dock from a work area. The taskbar strut is already out of `work_area`, so a Dock on
/// the same edge stacks beyond it.
pub(super) fn with_dock_reserve(work_area: Rect, dock: Option<(ReserveEdge, i32)>) -> Rect {
    from_core_rect(cut_dock(to_core_rect(work_area), dock))
}

/// The struts-reduced screen with the Dock reserve cut exactly once. `strut` is the folded
/// `[left, right, top, bottom]`. The Dock is cut only for the part its own struts do not cover, so
/// the result is also what `_NET_WORKAREA` publishes.
pub(super) fn strut_work_area(
    screen: Rect,
    strut: [u32; 4],
    dock: Option<(ReserveEdge, i32)>,
) -> Rect {
    let left = strut[0].min(screen.width.saturating_sub(1));
    let right = strut[1].min(screen.width.saturating_sub(left + 1));
    let top = strut[2].min(screen.height.saturating_sub(1));
    let bottom = strut[3].min(screen.height.saturating_sub(top + 1));
    with_dock_reserve(
        Rect::new(
            screen
                .x
                .saturating_add(i32::try_from(left).unwrap_or(i32::MAX)),
            screen
                .y
                .saturating_add(i32::try_from(top).unwrap_or(i32::MAX)),
            screen.width.saturating_sub(left + right).max(1),
            screen.height.saturating_sub(top + bottom).max(1),
        ),
        dock_reserve_uncovered_by_struts(strut.map(i64::from), dock),
    )
}

#[cfg(test)]
mod dock_reserve_vector_tests {
    use super::*;
    use flamewm_window_core::dock_reserve::dock_extent;

    /// The same vector pins `flamewm_window_core::dock_reserve::cut_dock`, which Wayland also uses.
    #[test]
    fn dock_stacks_above_a_bottom_taskbar() {
        let work = from_core_rect(flamewm_api::Rect::new(0, 0, 1280, 800 - 44));
        let expect = from_core_rect(flamewm_api::Rect::new(
            0,
            0,
            1280,
            800 - 44 - dock_extent(48),
        ));
        assert_eq!(
            with_dock_reserve(work, Some((ReserveEdge::Bottom, dock_extent(48)))),
            expect
        );
        assert_eq!(with_dock_reserve(work, None), work);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OutputWorkArea {
    pub(super) output: flamewm_api::OutputId,
    pub(super) geometry: Rect,
    pub(super) work_area: Rect,
    pub(super) primary: bool,
}

impl OutputWorkArea {
    pub(super) fn from_host(
        (output, geometry, work_area, primary): (
            flamewm_api::OutputId,
            flamewm_api::Rect,
            flamewm_api::Rect,
            bool,
        ),
    ) -> Self {
        Self {
            output,
            geometry: from_core_rect(geometry),
            work_area: from_core_rect(work_area),
            primary,
        }
    }
}

/// `RandR` topology-change flag. Set by notifications; consumed once per runtime turn.
#[derive(Debug, Default)]
pub(crate) struct TopologyDirty(bool);

impl TopologyDirty {
    pub(super) fn mark(&mut self) {
        self.0 = true;
    }

    pub(super) fn take(&mut self) -> bool {
        std::mem::take(&mut self.0)
    }

    pub(super) fn is_pending(&self) -> bool {
        self.0
    }
}

/// Work area of the output holding `rect`, else the global work area.
pub(super) fn work_area_for_rect_in(outputs: &[OutputWorkArea], global: Rect, rect: Rect) -> Rect {
    select_output_for_rect(outputs, rect).map_or(global, |index| outputs[index].work_area)
}

pub(super) fn select_output_for_rect(outputs: &[OutputWorkArea], rect: Rect) -> Option<usize> {
    let center_x = rect
        .x
        .saturating_add(i32::try_from(rect.width / 2).unwrap_or(i32::MAX));
    let center_y = rect
        .y
        .saturating_add(i32::try_from(rect.height / 2).unwrap_or(i32::MAX));
    if let Some(index) = outputs.iter().position(|output| {
        center_x >= output.geometry.x
            && center_x < output.geometry.right()
            && center_y >= output.geometry.y
            && center_y < output.geometry.bottom()
    }) {
        return Some(index);
    }
    outputs
        .iter()
        .enumerate()
        .map(|(index, output)| (index, rect_overlap_area(rect, output.geometry)))
        .filter(|&(_, area)| area > 0)
        .max_by_key(|&(index, area)| (area, std::cmp::Reverse(index)))
        .map(|(index, _)| index)
        .or_else(|| outputs.iter().position(|output| output.primary))
}

/// Geometry of the output `id` in `outputs`, while that output is still present.
pub(super) fn output_geometry(
    outputs: &[OutputWorkArea],
    id: &flamewm_api::OutputId,
) -> Option<Rect> {
    outputs
        .iter()
        .find(|output| &output.output == id)
        .map(|output| output.geometry)
}

/// Direction the monitor actions cycle outputs, in `RandR` output order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MonitorStep {
    Next,
    Prev,
}

/// Output `step` away from `from`, wrapping at the ends like mango's `monitor_from_cycle`.
/// `None` when there is no other output to cycle to.
pub(super) fn cycle_output_index(
    outputs: &[OutputWorkArea],
    from: usize,
    step: MonitorStep,
) -> Option<usize> {
    if outputs.len() < 2 || from >= outputs.len() {
        return None;
    }
    Some(match step {
        MonitorStep::Next => (from + 1) % outputs.len(),
        MonitorStep::Prev => (from + outputs.len() - 1) % outputs.len(),
    })
}

#[cfg(test)]
mod fullscreen_rehome_tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        from_core_rect(flamewm_api::Rect::new(x, y, width, height))
    }

    fn output(
        index: usize,
        geometry: flamewm_api::Rect,
        work: flamewm_api::Rect,
    ) -> OutputWorkArea {
        OutputWorkArea::from_host((
            flamewm_api::OutputId::new(format!("out{index}")),
            geometry,
            work,
            index == 0,
        ))
    }

    #[test]
    fn fullscreen_rehomes_to_the_output_including_the_taskbar_area() {
        // 1280x800 output, 44 px bottom taskbar: the work area is 1280x756.
        let outputs = [output(
            0,
            flamewm_api::Rect::new(0, 0, 1280, 800),
            flamewm_api::Rect::new(0, 0, 1280, 756),
        )];
        let global = rect(0, 0, 1280, 756);
        // A fullscreen frame remains over the taskbar after work-area reconciliation.
        assert_eq!(
            rehome_outer(
                PlacementMode::Fullscreen,
                rect(0, 0, 1280, 800),
                &outputs,
                global,
                0
            ),
            rect(0, 0, 1280, 800)
        );
    }

    #[test]
    fn fullscreen_on_a_second_output_uses_that_outputs_full_geometry() {
        // Each output has its own reserved panel strip, which fullscreen covers.
        let outputs = [
            output(
                0,
                flamewm_api::Rect::new(0, 0, 1280, 800),
                flamewm_api::Rect::new(0, 0, 1280, 756),
            ),
            output(
                1,
                flamewm_api::Rect::new(1280, 0, 1920, 1080),
                flamewm_api::Rect::new(1280, 36, 1920, 1044),
            ),
        ];
        let global = rect(0, 0, 3200, 756);
        assert_eq!(
            rehome_outer(
                PlacementMode::Fullscreen,
                rect(1280, 0, 1920, 1080),
                &outputs,
                global,
                0
            ),
            rect(1280, 0, 1920, 1080)
        );
    }

    #[test]
    fn fullscreen_keeps_its_output_when_the_layout_moves_under_it() {
        // The game covers output 1 at (1600, 0). A mode change makes output 1 1360x768 at the
        // origin and moves output 0 to its right, so the stale rect now centres on output 0.
        let before = [
            output(
                0,
                flamewm_api::Rect::new(0, 0, 1600, 900),
                flamewm_api::Rect::new(0, 0, 1600, 900),
            ),
            output(
                1,
                flamewm_api::Rect::new(1600, 0, 1920, 1080),
                flamewm_api::Rect::new(1600, 0, 1920, 1080),
            ),
        ];
        let after = [
            output(
                0,
                flamewm_api::Rect::new(1360, 0, 1600, 900),
                flamewm_api::Rect::new(1360, 0, 1600, 900),
            ),
            output(
                1,
                flamewm_api::Rect::new(0, 0, 1360, 768),
                flamewm_api::Rect::new(0, 0, 1360, 768),
            ),
        ];
        let outer = rect(1600, 0, 1920, 1080);
        let home = select_output_for_rect(&before, outer).map(|index| before[index].output.clone());
        assert_eq!(home, Some(flamewm_api::OutputId("out1".to_owned())));
        assert_eq!(select_output_for_rect(&after, outer), Some(0));
        let geometry = home.as_ref().and_then(|id| output_geometry(&after, id));
        assert_eq!(geometry, Some(rect(0, 0, 1360, 768)));
    }

    #[test]
    fn fullscreen_ignores_the_window_margin_like_a_real_fill() {
        let outputs = [output(
            0,
            flamewm_api::Rect::new(0, 0, 1280, 800),
            flamewm_api::Rect::new(0, 0, 1280, 800),
        )];
        assert_eq!(
            rehome_outer(
                PlacementMode::Fullscreen,
                rect(0, 0, 1280, 800),
                &outputs,
                rect(0, 0, 1280, 800),
                12
            ),
            rect(0, 0, 1280, 800)
        );
    }
}

#[cfg(test)]
mod monitor_cycle_tests {
    use super::*;

    fn outputs(count: usize) -> Vec<OutputWorkArea> {
        (0..count)
            .map(|index| {
                let offset = i32::try_from(index).expect("small test index") * 1280;
                OutputWorkArea::from_host((
                    flamewm_api::OutputId::new(format!("out{index}")),
                    flamewm_api::Rect::new(offset, 0, 1280, 800),
                    flamewm_api::Rect::new(offset, 0, 1280, 760),
                    index == 0,
                ))
            })
            .collect()
    }

    #[test]
    fn cycles_forward_and_backward_with_wrap() {
        let areas = outputs(3);
        assert_eq!(cycle_output_index(&areas, 0, MonitorStep::Next), Some(1));
        assert_eq!(cycle_output_index(&areas, 2, MonitorStep::Next), Some(0));
        assert_eq!(cycle_output_index(&areas, 0, MonitorStep::Prev), Some(2));
        assert_eq!(cycle_output_index(&areas, 1, MonitorStep::Prev), Some(0));
    }

    #[test]
    fn zero_one_or_invalid_current_output_has_no_target() {
        assert_eq!(cycle_output_index(&[], 0, MonitorStep::Next), None);
        assert_eq!(cycle_output_index(&outputs(1), 0, MonitorStep::Prev), None);
        assert_eq!(cycle_output_index(&outputs(2), 5, MonitorStep::Next), None);
    }
}

impl<C: Connection> Wm<'_, C> {
    pub(super) fn screen(&self) -> &Screen {
        &self.conn.setup().roots[self.screen_num]
    }

    pub(super) fn work_area(&self) -> Rect {
        // The strut fold and per-dock sanitising below are pure: reuse the last result while the
        // screen rect and dock reserve are unchanged. `mark_work_area` clears it on strut edits.
        let dock = crate::live_settings::dock_reserve();
        if let Some((screen, cached_dock, work)) = self.work_area_cache.get()
            && screen == self.screen_rect
            && cached_dock == dock
        {
            return work;
        }
        let (height, width) = (self.screen_rect.height, self.screen_rect.width);
        // (extent, start, end, limit) per edge: left, top, right, bottom.
        let edges = [
            (0, 4, 5, height),
            (1, 6, 7, height),
            (2, 8, 9, width),
            (3, 10, 11, width),
        ];
        let mut strut = self
            .dock_struts
            .values()
            .fold([0_u32; 4], |mut strut, dock| {
                // Reject a dock whose reservation would leave under a quarter of the output.
                let as_i32 = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
                let ranges = [[4, 5], [6, 7], [8, 9], [10, 11]]
                    .map(|[start, end]| [as_i32(dock[start]), as_i32(dock[end])]);
                let extents = [0, 1, 2, 3].map(|index| as_i32(dock[index]));
                let size = (
                    as_i32(self.screen_rect.width),
                    as_i32(self.screen_rect.height),
                );
                if sanitize_strut(extents, Some(ranges), size).is_none() {
                    return strut;
                }
                for (edge, (extent, start, end, limit)) in edges.into_iter().enumerate() {
                    if dock[extent] > 0 && dock[end] >= dock[start] && dock[start] < limit {
                        strut[edge] = strut[edge].max(dock[extent]);
                    }
                }
                strut
            });
        if strut == [0; 4] {
            strut[3] = u32::from(self.config.panel_reserve);
        }
        let work = strut_work_area(self.screen_rect, strut, dock);
        self.work_area_cache
            .set(Some((self.screen_rect, dock, work)));
        work
    }

    /// Consumes the `RandR` topology-change flag; true when the display snapshot must be refreshed.
    pub(crate) fn take_display_topology_dirty(&mut self) -> bool {
        self.display_topology_dirty.take()
    }

    pub(crate) fn set_output_work_areas(
        &mut self,
        areas: Vec<(
            flamewm_api::OutputId,
            flamewm_api::Rect,
            flamewm_api::Rect,
            bool,
        )>,
    ) -> Result<(), ReplyError> {
        let dock = crate::live_settings::dock_reserve();
        let dock_changed = self.applied_dock != dock;
        // Compare the host areas against the applied ones without materialising `next` on the
        // steady-state turn (this runs every reactor turn).
        let unchanged = !dock_changed
            && self.output_work_areas.len() == areas.len()
            && self
                .output_work_areas
                .iter()
                .zip(areas.iter())
                .all(|(applied, host)| {
                    let (output, geometry, work_area, primary) = host;
                    let work_area = if *primary {
                        with_dock_reserve(from_core_rect(*work_area), dock)
                    } else {
                        from_core_rect(*work_area)
                    };
                    applied.output == *output
                        && applied.geometry == from_core_rect(*geometry)
                        && applied.work_area == work_area
                        && applied.primary == *primary
                });
        if unchanged {
            return Ok(());
        }
        self.applied_dock = dock;
        let next = areas
            .into_iter()
            .map(OutputWorkArea::from_host)
            .map(|mut output| {
                if output.primary {
                    output.work_area = with_dock_reserve(output.work_area, dock);
                }
                output
            })
            .collect::<Vec<_>>();
        {
            self.finish_all_transitions()?;
            // A fullscreen client keeps the output it covers by identity, not by where its rect
            // lands in the new layout. The homes are read from the layout its rect was fitted to.
            let homes = self.fullscreen_homes();
            self.output_work_areas = next;
            self.rehome_fullscreen(&homes)?;
            // The wallpaper behind titlebars is laid out per output, as the desktop draws it.
            let geometries = self
                .output_work_areas
                .iter()
                .map(|output| {
                    let rect = output.geometry;
                    (rect.x, rect.y, rect.width, rect.height)
                })
                .collect::<Vec<_>>();
            crate::frame::titlebar_backdrop::set_wallpaper_outputs(&geometries);
            self.publish_wallpaper_layout()?;
            self.reconcile_work_area()?;
            // `_NET_WORKAREA` is published from `work_area()`, so it must follow the Dock reserve too.
            self.publish_workspace_metadata()?;
        }
        Ok(())
    }

    /// The output each fullscreen client covers, read from the current layout.
    fn fullscreen_homes(&self) -> Vec<(Window, flamewm_api::OutputId)> {
        self.clients
            .iter()
            .filter(|(_, state)| state.is_fullscreen() && !state.minimized)
            .filter_map(|(&window, state)| {
                let index = select_output_for_rect(&self.output_work_areas, state.outer)?;
                Some((window, self.output_work_areas[index].output.clone()))
            })
            .collect()
    }

    /// Moves each fullscreen client onto the geometry of its home output in the new layout.
    /// A home that vanished is left to the centre-based rehome in `reconcile_work_area`.
    fn rehome_fullscreen(
        &mut self,
        homes: &[(Window, flamewm_api::OutputId)],
    ) -> Result<(), ReplyError> {
        for (window, home) in homes {
            let Some(geometry) = output_geometry(&self.output_work_areas, home) else {
                continue;
            };
            let Some(state) = self.clients.get_mut(window) else {
                continue;
            };
            if geometry == state.outer {
                continue;
            }
            state.set_outer(geometry);
            self.apply_frame_geometry(*window)?;
            self.publish_window_state(*window)?;
        }
        Ok(())
    }

    pub(super) fn output_for_rect(&self, rect: Rect) -> Option<&OutputWorkArea> {
        select_output_for_rect(&self.output_work_areas, rect)
            .map(|index| &self.output_work_areas[index])
    }

    pub(super) fn work_area_for_rect(&self, rect: Rect) -> Rect {
        work_area_for_rect_in(&self.output_work_areas, self.work_area(), rect)
    }

    pub(super) fn output_for_point(
        &self,
        x: i32,
        y: i32,
        fallback: Rect,
    ) -> Option<&OutputWorkArea> {
        self.output_work_areas
            .iter()
            .find(|output| {
                x >= output.geometry.x
                    && x < output.geometry.right()
                    && y >= output.geometry.y
                    && y < output.geometry.bottom()
            })
            .or_else(|| self.output_for_rect(fallback))
    }

    /// Output geometry and its work area at a root point; falls back to the primary work area.
    pub(super) fn snap_zones_at(&self, root_x: i16, root_y: i16, fallback: Rect) -> (Rect, Rect) {
        self.output_for_point(i32::from(root_x), i32::from(root_y), fallback)
            .map_or_else(
                || (self.work_area(), self.work_area()),
                |o| (o.geometry, o.work_area),
            )
    }

    /// Snap target for a root point, with the work area of the output the target was picked on.
    /// Far edges use the physical output so bottom/right docks do not hide the corners from the
    /// pointer.
    pub(super) fn snap_zone_at(
        &self,
        root_x: i16,
        root_y: i16,
        fallback: Rect,
    ) -> (SnapTarget, Rect) {
        let (output, work) = self.snap_zones_at(root_x, root_y, fallback);
        let target = crate::live_settings::snap_target_in_output(
            flamewm_api::Point::new(i32::from(root_x), i32::from(root_y)),
            to_core_rect(output),
            to_core_rect(work),
        );
        (target, work)
    }
}

#[cfg(test)]
mod dock_work_area_tests {
    use super::*;

    fn output() -> Rect {
        Rect::new(0, 0, 1280, 800)
    }

    #[test]
    fn dock_above_a_bottom_taskbar_stacks_on_the_remaining_area() {
        let after_taskbar = Rect::new(0, 0, 1280, 756);
        let dock = Some((ReserveEdge::Bottom, 72));
        assert_eq!(
            with_dock_reserve(after_taskbar, dock),
            Rect::new(0, 0, 1280, 684)
        );
    }

    #[test]
    fn dock_without_taskbar_cuts_only_its_edge() {
        assert_eq!(
            with_dock_reserve(output(), Some((ReserveEdge::Left, 72))),
            Rect::new(72, 0, 1208, 800)
        );
    }

    #[test]
    fn hidden_dock_leaves_the_taskbar_area_untouched() {
        let after_taskbar = Rect::new(0, 0, 1280, 756);
        assert_eq!(with_dock_reserve(after_taskbar, None), after_taskbar);
    }

    #[test]
    fn dock_strut_on_its_edge_is_not_reserved_twice() {
        // Left Dock at 72 px: its own strut already holds 72 px on the left.
        let strut = [72, 0, 0, 44];
        let dock = Some((ReserveEdge::Left, 72));
        assert_eq!(dock_reserve_uncovered_by_struts(strut, dock), None);
        assert_eq!(
            with_dock_reserve(output(), dock_reserve_uncovered_by_struts(strut, dock)),
            output()
        );
    }

    #[test]
    fn published_workarea_cuts_a_strut_covered_dock_once() {
        // Bottom Dock at 72 px publishes its own 72 px bottom strut.
        let dock = Some((ReserveEdge::Bottom, 72));
        assert_eq!(
            strut_work_area(output(), [0, 0, 0, 72], dock),
            Rect::new(0, 0, 1280, 728)
        );
    }

    #[test]
    fn published_workarea_cuts_an_uncovered_dock_once() {
        let dock = Some((ReserveEdge::Bottom, 72));
        assert_eq!(
            strut_work_area(output(), [0; 4], dock),
            Rect::new(0, 0, 1280, 728)
        );
        assert_eq!(strut_work_area(output(), [0; 4], None), output());
    }
}
