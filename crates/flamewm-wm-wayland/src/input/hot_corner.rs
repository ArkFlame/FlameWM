//! `hotCorner.*` on Wayland. Pointer motion feeds the dwell state shared with the X11 WM
//! (`flamewm_window_core::hot_corner`), and a completed dwell runs the same actions. A pending dwell
//! is woken by a [`DeadlineTimer`], so a pointer that rests in a corner still fires.

use std::time::Instant;

use flamewm_api::shortcuts::{ACTION_SESSION_LOCK, ACTION_SHOW_DESKTOP};
use flamewm_platform::settings::HotCornerAction;
use flamewm_window_core::hot_corner::{Corner, CornerDwell, Dwell, corner_at, corner_index};

use super::deadline_timer::DeadlineTimer;
use crate::model::Mode;
use crate::state::State;

pub(crate) struct HotCornerState {
    actions: [HotCornerAction; 4],
    dwell: CornerDwell,
    /// Origin of the dwell clock; `CornerDwell` takes milliseconds since this instant.
    epoch: Instant,
    timer: DeadlineTimer,
}

impl HotCornerState {
    pub(crate) fn new(actions: [HotCornerAction; 4]) -> Self {
        Self {
            actions,
            dwell: CornerDwell::default(),
            epoch: Instant::now(),
            timer: DeadlineTimer::default(),
        }
    }

    fn armed(&self) -> bool {
        self.actions
            .iter()
            .any(|action| *action != HotCornerAction::None)
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl State {
    /// Applies `hotCorner.*`. A change drops any pending dwell, so an old corner cannot fire under
    /// the new actions.
    pub(crate) fn hot_corners_configure(&mut self, actions: [HotCornerAction; 4]) {
        if self.hot_corner.actions == actions {
            return;
        }
        self.hot_corner.timer.cancel(&self.loop_handle);
        self.hot_corner = HotCornerState::new(actions);
    }

    /// Samples the pointer after a motion has been placed. Costs one comparison while no corner has
    /// an action.
    pub(crate) fn hot_corner_sample(&mut self) {
        if !self.hot_corner.armed() {
            return;
        }
        let corner = self.hot_corner_under_pointer();
        self.hot_corner_update(corner);
    }

    /// The corner under the pointer, or `None` while something else owns the pointer: a move or
    /// resize grab, a fullscreen focus (a game or video keeps its edge pixels) or a session lock.
    fn hot_corner_under_pointer(&self) -> Option<Corner> {
        let blocked = !crate::session_lock::shortcuts_active(self.session_locked)
            || self.grab.is_some()
            || self.focused_is_fullscreen();
        if blocked {
            return None;
        }
        let primary = [self.output_rect()];
        let outputs = crate::output_layout::pointer_layout(&self.pointer_layout, &primary);
        // Floor, not truncation: a point just left of the layout origin belongs to no output.
        let x = self.pointer.x.floor() as i32;
        let y = self.pointer.y.floor() as i32;
        outputs.iter().find_map(|output| {
            corner_at(
                x,
                y,
                flamewm_api::Rect::new(output.x, output.y, output.w, output.h),
            )
        })
    }

    pub(crate) fn focused_is_fullscreen(&self) -> bool {
        self.focused
            .and_then(|id| self.model.get(id))
            .is_some_and(|window| window.mode == Mode::Fullscreen)
    }

    fn hot_corner_update(&mut self, corner: Option<Corner>) {
        let now = self.hot_corner.now_ms();
        match self.hot_corner.dwell.update(corner, now) {
            Dwell::Idle => {
                self.hot_corner
                    .timer
                    .sync(&self.loop_handle, None, now, hot_corner_timer_fired);
            }
            Dwell::Pending { deadline_ms, .. } => {
                self.hot_corner.timer.sync(
                    &self.loop_handle,
                    Some(deadline_ms),
                    now,
                    hot_corner_timer_fired,
                );
            }
            Dwell::Fire(corner) => {
                self.hot_corner
                    .timer
                    .sync(&self.loop_handle, None, now, hot_corner_timer_fired);
                self.hot_corner_run(corner);
            }
        }
    }

    fn hot_corner_run(&mut self, corner: Corner) {
        match self.hot_corner.actions[corner_index(corner)] {
            // Overview has no Wayland backend yet, as on X11: the setting is accepted and ignored.
            HotCornerAction::None | HotCornerAction::Overview => {}
            HotCornerAction::ShowDesktop => self.dispatch_action(ACTION_SHOW_DESKTOP),
            HotCornerAction::Lock => self.dispatch_action(ACTION_SESSION_LOCK),
        }
    }
}

/// The dwell deadline arrived: the corner under the pointer decides again, and fires if it still holds.
fn hot_corner_timer_fired(state: &mut State) {
    state.hot_corner.timer.fired();
    state.hot_corner_sample();
}
