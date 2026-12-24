//! Desktop switching while a window is dragged: the pointer dwells on an outer edge of the layout
//! and the grabbed window crosses to the adjacent desktop, and a workspace shortcut during a drag
//! carries the window too (KWin: `ScreenEdges::handle` gives desktop switching priority while a
//! window moves, and `Workspace::updateWindowVisibilityOnDesktopChange` moves the grabbed window
//! with any desktop change). The policy is shared with X11 in `flamewm_window_core::desktop_edge`.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Point};

use flamewm_window_core::desktop_edge::{
    Area, DRAG_EDGE_DWELL_MS, DragEdge, EdgeDragPending, MouseWorkspaceCooldowns, arrival_frame_x,
    arrival_frame_y, arrival_point, drag_edge_ready, edge_at, grid_target,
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
        let Some(side) = edge_at(x, y, self.desktop_edge_area())
            .filter(|side| grid_target(current, count, *side).is_some())
        else {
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

    /// Shortcut path: a workspace switch during an activated move carries the grabbed window.
    /// Returns `false` when no such move is in progress, so the caller switches as usual.
    pub(crate) fn carry_grabbed_to_workspace(&mut self, target: usize) -> bool {
        let Some(Grab::Move {
            id,
            activated: true,
            ..
        }) = self.grab
        else {
            return false;
        };
        let pointer = (self.pointer.x, self.pointer.y);
        self.carry_window(id, target, None, pointer)
    }

    /// The outer boundary of every output in the pointer layout. Seams between outputs are inside it
    /// and never count as an edge (KWin creates edges only where no other screen continues).
    fn desktop_edge_area(&self) -> Area {
        let primary = [self.output_rect()];
        let outputs = crate::output_layout::pointer_layout(&self.pointer_layout, &primary);
        let mut left = i32::MAX;
        let mut top = i32::MAX;
        let mut right = i32::MIN;
        let mut bottom = i32::MIN;
        for output in outputs {
            left = left.min(output.x);
            top = top.min(output.y);
            right = right.max(output.x.saturating_add(output.w));
            bottom = bottom.max(output.y.saturating_add(output.h));
        }
        if left > right || top > bottom {
            return Area::new(0, 0, 0, 0);
        }
        Area::new(left, top, right - left, bottom - top)
    }

    /// Moves the grabbed window across `side` to `target` and places it where the pointer arrives.
    fn carry_crossing(
        &mut self,
        id: WindowId,
        side: DragEdge,
        target: usize,
    ) -> Option<Point<f64, Logical>> {
        let rect = self.model.get(id)?.rect;
        let (x, y) = (self.pointer.x.floor() as i32, self.pointer.y.floor() as i32);
        let (ax, ay) = arrival_point(x, y, self.desktop_edge_area(), side, rect.h);
        let placed = match side {
            DragEdge::Left | DragEdge::Right => Rect {
                x: arrival_frame_x(ax, rect.w, side),
                ..rect
            },
            DragEdge::Top | DragEdge::Bottom => Rect {
                y: arrival_frame_y(ay, side),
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

/// The dwell deadline arrived: the pointer decides again at its last known position.
fn desktop_edge_timer_fired(state: &mut State) {
    state.desktop_edge.timer.fired();
    state.desktop_edge_sample();
}
