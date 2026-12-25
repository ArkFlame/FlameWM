//! Desktop switching while a window is dragged: the pointer dwells on an outer edge of the layout
//! and the grabbed window crosses to the adjacent desktop. Explicit desktop switches leave the
//! window on its source until release. The edge policy is shared with X11 in
//! `flamewm_window_core::desktop_edge`.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Point};

use flamewm_window_core::desktop_edge::{
    Area, DRAG_EDGE_DWELL_MS, DragEdge, EdgeDragPending, MouseWorkspaceCooldowns, arrival_frame_x,
    arrival_frame_y, arrival_point, drag_edge_ready, grid_target, neighbour_edge_at,
};

use super::deadline_timer::DeadlineTimer;
use crate::model::{Rect, WindowId};
use crate::state::{Grab, State};

pub(crate) struct DesktopEdgeState {
    pending: Option<EdgeDragPending<WindowId>>,
    cooldowns: MouseWorkspaceCooldowns,
    /// Origin of the clock the timer deadlines are expressed on.
    epoch: Instant,
    timer: DeadlineTimer,
}

impl Default for DesktopEdgeState {
    fn default() -> Self {
        Self {
            pending: None,
            cooldowns: MouseWorkspaceCooldowns::default(),
            epoch: Instant::now(),
            timer: DeadlineTimer::default(),
        }
    }
}

impl DesktopEdgeState {
    fn ms(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_millis()).unwrap_or(u64::MAX)
    }
}

impl State {
    /// Samples the activated move grab at the pointer. Returns the arrival point when the window
    /// was carried to the neighbouring desktop; the caller continues the motion from there.
    pub(crate) fn desktop_edge_sample(&mut self) -> Option<Point<f64, Logical>> {
        let Some(Grab::Move {
            id,
            activated: true,
            ..
        }) = self.grab
        else {
            self.desktop_edge_disarm();
            return None;
        };
        let x = self.pointer.x.floor() as i32;
        let y = self.pointer.y.floor() as i32;
        let current = self.model.current_workspace();
        let count = self.model.workspace_count();
        let Some(side) = neighbour_edge_at(x, y, self.desktop_edge_area(), current, count) else {
            self.desktop_edge_disarm();
            return None;
        };
        let now = Instant::now();
        let (pending, ready) = drag_edge_ready(self.desktop_edge.pending, id, side, now);
        self.desktop_edge.pending = pending;
        let mut arrival = None;
        if ready
            && self
                .desktop_edge
                .cooldowns
                .remaining(side.axis(), now)
                .is_zero()
            && let Some(target) = grid_target(current, count, side)
        {
            // A refused carry restarts the dwell: keeping `ready` would re-fire at once.
            self.desktop_edge.pending = None;
            arrival = self.carry_crossing(id, side, target);
            if arrival.is_some() {
                self.desktop_edge
                    .cooldowns
                    .record(side.axis(), Instant::now());
            }
        }
        self.desktop_edge_arm();
        arrival
    }

    /// Whether desktop switching owns the outer edge under `pointer`: no snap zone may apply there.
    pub(crate) fn desktop_edge_holds(&self, pointer: Point<f64, Logical>) -> bool {
        neighbour_edge_at(
            pointer.x.floor() as i32,
            pointer.y.floor() as i32,
            self.desktop_edge_area(),
            self.model.current_workspace(),
            self.model.workspace_count(),
        )
        .is_some()
    }

    /// The outer boundary of every output in the pointer layout. Seams between outputs are inside it
    /// and never count as an edge (`KWin` creates edges only where no other screen continues).
    fn desktop_edge_area(&self) -> Area {
        let primary = [self.output_rect()];
        layout_area(crate::output_layout::pointer_layout(
            &self.pointer_layout,
            &primary,
        ))
    }

    /// Moves the grabbed window across `side` to `target` and places it where the pointer arrives.
    fn carry_crossing(
        &mut self,
        id: WindowId,
        side: DragEdge,
        target: usize,
    ) -> Option<Point<f64, Logical>> {
        let window = self.model.get(id)?;
        let rect = window.rect;
        let titlebar = window.band_drawn();
        let (x, y) = (self.pointer.x.floor() as i32, self.pointer.y.floor() as i32);
        let (ax, ay) = arrival_point(x, y, self.desktop_edge_area(), side, rect.h);
        let placed = match side {
            DragEdge::Left | DragEdge::Right => Rect {
                x: arrival_frame_x(ax, rect.w, side),
                ..rect
            },
            DragEdge::Top | DragEdge::Bottom => Rect {
                y: arrival_client_y(ay, side, titlebar),
                ..rect
            },
        };
        let arrival = (f64::from(ax), f64::from(ay));
        self.carry_window(id, target, Some(placed), arrival)
            .then(|| Point::from(arrival))
    }

    /// The one place a grabbed window changes desktop. It keeps the grab alive: the grab is
    /// re-anchored at `pointer`, so the next motion moves the window relative to where it now is.
    fn carry_window(
        &mut self,
        id: WindowId,
        target: usize,
        placed: Option<Rect>,
        pointer: (f64, f64),
    ) -> bool {
        let Some(Grab::Move {
            titlebar,
            client_owned,
            ..
        }) = self.grab
        else {
            return false;
        };
        if target == self.model.current_workspace() || target >= self.model.workspace_count() {
            return false;
        }
        if self.model.get(id).is_none() {
            return false;
        }
        self.model.move_to_workspace(id, target);
        self.model.switch_workspace(target);
        if let Some(rect) = placed {
            self.model.set_rect(id, rect);
            // A dwell timer can carry the window without a subsequent motion event. Refresh its
            // output membership here too, including for XWayland and fractional scale updates.
            self.refresh_window_outputs();
        }
        let Some(managed) = self.model.get(id).cloned() else {
            return false;
        };
        let mut regrab = Grab::move_window(id, pointer, &managed, titlebar, client_owned);
        regrab.mark_activated();
        self.grab = Some(regrab);
        let location = Point::from(pointer);
        self.pointer = location;
        self.raw_pointer = location;
        self.pointer_hit = None;
        self.snap_preview.hide();
        self.pending_configure = Some(id);
        self.set_focus(Some(id));
        self.request_paint();
        self.request_redraw();
        true
    }

    /// Re-arms the wake-up for a pending dwell: at its end, or at the end of the cooldown when
    /// that is later. Nothing pending cancels the timer.
    fn desktop_edge_arm(&mut self) {
        let now = Instant::now();
        let wake = self.desktop_edge.pending.map(|pending| {
            let dwell_end = pending.since + Duration::from_millis(u64::from(DRAG_EDGE_DWELL_MS));
            let cooldown_end = now
                + self
                    .desktop_edge
                    .cooldowns
                    .remaining(pending.side.axis(), now);
            dwell_end.max(cooldown_end)
        });
        let at_ms = wake.map(|at| self.desktop_edge.ms(at));
        let now_ms = self.desktop_edge.ms(now);
        self.desktop_edge
            .timer
            .sync(&self.loop_handle, at_ms, now_ms, desktop_edge_timer_fired);
    }

    fn desktop_edge_disarm(&mut self) {
        self.desktop_edge.pending = None;
        self.desktop_edge_arm();
    }
}

/// Window model rectangles use client coordinates. Convert the arrival frame origin once so
/// the titlebar remains under the pointer after a vertical desktop crossing.
fn arrival_client_y(pointer_y: i32, side: DragEdge, titlebar: bool) -> i32 {
    let frame_y = arrival_frame_y(pointer_y, side);
    if titlebar {
        frame_y.saturating_add(crate::model::TITLEBAR_HEIGHT)
    } else {
        frame_y
    }
}

/// Bounding box of the outputs in the pointer layout. Edges are its outer sides only, so a seam
/// between two monitors is never an edge (`KWin` creates edges only where no other screen continues).
pub(crate) fn layout_area(outputs: &[Rect]) -> Area {
    let Some(first) = outputs.first() else {
        return Area::new(0, 0, 0, 0);
    };
    let (mut left, mut top) = (first.x, first.y);
    let (mut right, mut bottom) = (
        first.x.saturating_add(first.w),
        first.y.saturating_add(first.h),
    );
    for output in &outputs[1..] {
        left = left.min(output.x);
        top = top.min(output.y);
        right = right.max(output.x.saturating_add(output.w));
        bottom = bottom.max(output.y.saturating_add(output.h));
    }
    Area::new(left, top, right - left, bottom - top)
}

/// The dwell deadline arrived: the pointer decides again at its last known position.
fn desktop_edge_timer_fired(state: &mut State) {
    state.desktop_edge.timer.fired();
    state.desktop_edge_sample();
}

#[cfg(test)]
mod tests {
    use super::*;
    use flamewm_window_core::desktop_edge::edge_at;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn empty_layout_has_no_edges() {
        let area = layout_area(&[]);
        assert_eq!(edge_at(0, 0, area), None);
    }

    #[test]
    fn vertical_arrival_accounts_for_the_titlebar_in_client_coordinates() {
        let frame = arrival_frame_y(24, DragEdge::Bottom);
        assert_eq!(arrival_client_y(24, DragEdge::Bottom, false), frame);
        assert_eq!(
            arrival_client_y(24, DragEdge::Bottom, true) - crate::model::TITLEBAR_HEIGHT,
            frame
        );
        assert_eq!(arrival_client_y(700, DragEdge::Top, false), 684);
    }

    #[test]
    fn single_output_edges_are_its_sides() {
        let area = layout_area(&[rect(0, 0, 1280, 800)]);
        assert_eq!(edge_at(0, 400, area), Some(DragEdge::Left));
        assert_eq!(edge_at(1279, 400, area), Some(DragEdge::Right));
        assert_eq!(edge_at(640, 0, area), Some(DragEdge::Top));
        assert_eq!(edge_at(640, 799, area), Some(DragEdge::Bottom));
    }

    #[test]
    fn inner_seam_between_side_by_side_monitors_is_not_an_edge() {
        // Primary 0..1280 and a second monitor 1280..2560 to its right.
        let area = layout_area(&[rect(0, 0, 1280, 800), rect(1280, 0, 1280, 800)]);
        assert_eq!(edge_at(1279, 400, area), None);
        assert_eq!(edge_at(1280, 400, area), None);
        assert_eq!(edge_at(2559, 400, area), Some(DragEdge::Right));
        assert_eq!(edge_at(0, 400, area), Some(DragEdge::Left));
    }

    #[test]
    fn seam_with_a_shorter_neighbour_stays_inside_the_layout() {
        // The second monitor is shorter; the bottom of the first one below y=600 borders nothing,
        // so only the bounding box edge counts, which is the layout's real outer boundary.
        let area = layout_area(&[rect(0, 0, 1280, 1000), rect(1280, 0, 1280, 600)]);
        assert_eq!(edge_at(1279, 800, area), None);
        assert_eq!(edge_at(2559, 300, area), Some(DragEdge::Right));
    }

    #[test]
    fn secondary_monitor_left_of_primary_has_negative_origin() {
        let area = layout_area(&[rect(0, 0, 1280, 800), rect(-1920, 0, 1920, 1080)]);
        assert_eq!(edge_at(-1920, 500, area), Some(DragEdge::Left));
        assert_eq!(edge_at(-1921, 500, area), None);
        assert_eq!(edge_at(-1900, 500, area), None);
        assert_eq!(edge_at(1279, 400, area), Some(DragEdge::Right));
    }

    #[test]
    fn vertical_stack_has_inner_horizontal_seam_but_outer_top_and_bottom() {
        let area = layout_area(&[rect(0, 0, 1280, 800), rect(0, 800, 1280, 800)]);
        assert_eq!(edge_at(640, 799, area), None);
        assert_eq!(edge_at(640, 800, area), None);
        assert_eq!(edge_at(640, 0, area), Some(DragEdge::Top));
        assert_eq!(edge_at(640, 1599, area), Some(DragEdge::Bottom));
    }
}
