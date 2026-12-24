//! Shake-to-locate on Wayland. libinput's unaccelerated horizontal deltas feed the pure detector from
//! `flamewm-platform`, as the X11 raw-motion feed does. A shake enlarges the compositor's named
//! cursors; the restore returns them to the size they had before the first enlarge, which is the
//! nominal size on screen. The only timer is the pending restore, a [`DeadlineTimer`].

use std::time::Instant;

use flamewm_platform::shake::{ShakeEvent, ShakeLocate, enlarged_cursor_size};

use super::deadline_timer::DeadlineTimer;
use crate::state::State;

pub(crate) struct ShakeState {
    machine: ShakeLocate,
    /// Origin of the machine clock, in milliseconds.
    epoch: Instant,
    enabled: bool,
    /// The cursor size before the current enlarge; `None` while the nominal size is on screen.
    restore_size: Option<u32>,
    /// Wake-up for the pending restore.
    timer: DeadlineTimer,
}

impl ShakeState {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            machine: ShakeLocate::new(),
            epoch: Instant::now(),
            enabled,
            restore_size: None,
            timer: DeadlineTimer::default(),
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl State {
    pub(crate) fn nominal_cursor_size(&self) -> u32 {
        self.shake.restore_size.unwrap_or(self.cursors.size())
    }

    /// Apply a live size change without losing it if shake-to-locate is active.
    pub(crate) fn configure_cursor_size(&mut self, size: u32) {
        let previous = self.cursors.size();
        let size = size.clamp(8, 256);
        if let Some(nominal) = self.shake.restore_size.as_mut() {
            *nominal = size;
            self.cursors.set_size(enlarged_cursor_size(size));
        } else {
            self.cursors.set_size(size);
        }
        if self.cursors.size() != previous {
            self.request_cursor_paint();
        }
    }

    /// Applies `shakeToLocate`. Turning the feature off while the cursor is enlarged restores it at
    /// once; the detector drops its history, as on X11.
    pub(crate) fn shake_configure(&mut self, enabled: bool) {
        self.shake.enabled = enabled;
        let now = self.shake.now_ms();
        if self.shake.machine.restore_due(now, enabled) {
            self.shake_restore();
        }
        self.shake_arm();
    }

    /// One unaccelerated horizontal delta at device time `time_ms`. Enlarges the cursor on the
    /// completing sample; a later shake while enlarged only restarts the window.
    pub(crate) fn shake_motion(&mut self, dx: i32, time_ms: u32) {
        if !self.shake.enabled {
            return;
        }
        let now = self.shake.now_ms();
        if self.shake.machine.feed_motion(time_ms, dx, now) == ShakeEvent::Enlarged {
            let nominal = *self
                .shake
                .restore_size
                .get_or_insert_with(|| self.cursors.size());
            self.cursors.set_size(enlarged_cursor_size(nominal));
            self.request_cursor_paint();
        }
        self.shake_arm();
    }

    fn shake_arm(&mut self) {
        let now = self.shake.now_ms();
        let deadline = self.shake.machine.deadline_ms();
        self.shake
            .timer
            .sync(&self.loop_handle, deadline, now, shake_timer_fired);
    }

    fn shake_restore(&mut self) {
        if let Some(nominal) = self.shake.restore_size.take() {
            self.cursors.set_size(nominal);
            self.request_cursor_paint();
        }
    }
}

/// The restore deadline arrived, or a later shake moved it: restore when the window has ended,
/// otherwise wait for the current deadline.
fn shake_timer_fired(state: &mut State) {
    state.shake.timer.fired();
    let now = state.shake.now_ms();
    if state.shake.machine.restore_due(now, state.shake.enabled) {
        state.shake_restore();
    }
    state.shake_arm();
}
