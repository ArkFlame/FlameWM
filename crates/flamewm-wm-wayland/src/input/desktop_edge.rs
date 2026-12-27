//! Desktop switching while a window is dragged: the pointer dwells on an outer edge of the layout
//! and the desktop switches under the grabbed window. Edge and explicit switches alike leave the
//! window on its source until release. The edge policy is shared with X11 in
//! `flamewm_window_core::desktop_edge`.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Point};

use flamewm_window_core::desktop_edge::{
    Area, DRAG_EDGE_DWELL_MS, DragEdge, EdgeDragPending, MouseWorkspaceCooldowns, arrival_point,
    drag_edge_ready, grid_target, neighbour_edge_in_layout, output_at,
};
use flamewm_window_core::pointer_edge::{PointerEdgeAction, PointerEdgeSettings, PointerEdges};

use super::deadline_timer::DeadlineTimer;
use super::pointer::client_button_held;
use crate::model::WindowId;
use crate::state::{Grab, State};

pub(crate) struct DesktopEdgeState {
    pending: Option<EdgeDragPending<WindowId>>,
    cooldowns: MouseWorkspaceCooldowns,
    /// Push state for pointer-only switching (no window grab), see [`State::pointer_edge_motion`].
    pointer: PointerEdges,
    /// `desktopEdge.*`, applied from the settings snapshot.
    pointer_settings: PointerEdgeSettings,
    /// Origin of the clock the timer deadlines are expressed on.
    epoch: Instant,
    timer: DeadlineTimer,
}

impl Default for DesktopEdgeState {
    fn default() -> Self {
        Self {
            pending: None,
            cooldowns: MouseWorkspaceCooldowns::default(),
            pointer: PointerEdges::default(),
            pointer_settings: PointerEdgeSettings::DEFAULT,
            epoch: Instant::now(),
            timer: DeadlineTimer::default(),
        }
    }
}

impl DesktopEdgeState {
    fn ms(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_millis()).unwrap_or(u64::MAX)
    }

    /// Applies `desktopEdge.*`. A changed setting restarts any push in progress.
    pub(crate) fn configure_pointer_edge(&mut self, settings: PointerEdgeSettings) {
        if settings != self.pointer_settings {
            self.pointer_settings = settings;
            self.pointer = PointerEdges::default();
        }
    }
}

impl State {
    /// Samples the activated move grab at the pointer. Returns the arrival point when the desktop
    /// switched under the window; the caller continues the motion from there.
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
        let Some(side) =
            neighbour_edge_in_layout(x, y, self.desktop_edge_outputs(), current, count)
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
            // A refused switch restarts the dwell: keeping `ready` would re-fire at once.
            self.desktop_edge.pending = None;
            arrival = self.cross_edge(id, side, target);
            if arrival.is_some() {
                self.desktop_edge
                    .cooldowns
                    .record(side.axis(), Instant::now());
            }
        }
        self.desktop_edge_arm();
        arrival
    }

    /// Pointer-only switching (no window grab): a push onto an outer edge is pushed back, and after
    /// `desktopEdge.delayMs` of pushing the desktop switches and the pointer lands inside the far edge
    /// (`KWin` `ScreenEdges`). Returns the point the motion continues from after a push-back or a warp.
    /// Suppressed while a grab, a held button (a slider or selection drag in a client), a confined or
    /// locked pointer, or a fullscreen focus holds the pointer.
    pub(crate) fn pointer_edge_motion(
        &mut self,
        location: Point<f64, Logical>,
    ) -> Option<Point<f64, Logical>> {
        let settings = self.desktop_edge.pointer_settings;
        if !settings.enabled
            || self.grab.is_some()
            || client_button_held()
            || self.focused_is_fullscreen()
        {
            self.desktop_edge.pointer = PointerEdges::default();
            return None;
        }
        let pointer = (location.x.floor() as i32, location.y.floor() as i32);
        let now = self.desktop_edge.ms(Instant::now());
        // A copy keeps the layout borrow below free of the `desktop_edge` field borrow.
        let mut edges = self.desktop_edge.pointer;
        let action = edges.check(
            now,
            pointer,
            self.desktop_edge_outputs(),
            self.model.current_workspace(),
            self.model.workspace_count(),
            settings,
        );
        self.desktop_edge.pointer = edges;
        match action {
            PointerEdgeAction::Idle => None,
            PointerEdgeAction::PushBack { x, y } => Some(self.warp_pointer_edge(x, y)),
            PointerEdgeAction::Switch { target, x, y } => {
                if !self.model.switch_workspace(target) {
                    return None;
                }
                self.refocus_holding_grab();
                let point = self.warp_pointer_edge(x, y);
                self.request_paint();
                self.request_redraw();
                Some(point)
            }
        }
    }

    fn warp_pointer_edge(&mut self, x: i32, y: i32) -> Point<f64, Logical> {
        let point = Point::from((f64::from(x), f64::from(y)));
        self.pointer = point;
        self.raw_pointer = point;
        self.pointer_hit = None;
        point
    }

    /// Whether desktop switching owns the outer edge under `pointer`: no snap zone may apply there.
    pub(crate) fn desktop_edge_holds(&self, pointer: Point<f64, Logical>) -> bool {
        neighbour_edge_in_layout(
            pointer.x.floor() as i32,
            pointer.y.floor() as i32,
            self.desktop_edge_outputs(),
            self.model.current_workspace(),
            self.model.workspace_count(),
        )
        .is_some()
    }

    /// The outputs of the pointer layout, or the primary output alone when no layout is stored (the
    /// same fallback as `output_layout::pointer_layout`). Each output's own sides are its edges, so
    /// the layout is never measured as one box (`KWin` creates edges only where no other screen
    /// continues).
    fn desktop_edge_outputs(&self) -> impl Iterator<Item = Area> + Clone + '_ {
        let fallback = self.pointer_layout.is_empty().then(|| self.output_rect());
        self.pointer_layout
            .iter()
            .copied()
            .chain(fallback)
            .map(|rect| Area::new(rect.x, rect.y, rect.w, rect.h))
    }

    /// Switches to `target` under a held window and moves the pointer to where it arrives. The
    /// window stays on its source desktop, and keeps following the grab, until the button release
    /// moves it.
    fn cross_edge(
        &mut self,
        id: WindowId,
        side: DragEdge,
        target: usize,
    ) -> Option<Point<f64, Logical>> {
        let height = self.model.get(id)?.rect.h;
        let (x, y) = (self.pointer.x.floor() as i32, self.pointer.y.floor() as i32);
        let area = output_at(x, y, self.desktop_edge_outputs())?;
        let (ax, ay) = arrival_point(x, y, area, side, height);
        if !self.model.switch_workspace(target) {
            return None;
        }
        let location = Point::from((f64::from(ax), f64::from(ay)));
        self.pointer = location;
        self.raw_pointer = location;
        self.pointer_hit = None;
        self.snap_preview.hide();
        self.refocus_holding_grab();
        self.request_paint();
        self.request_redraw();
        Some(location)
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
