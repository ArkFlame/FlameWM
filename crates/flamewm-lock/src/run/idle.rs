//! Idle screensaver phases, Ribbons background animation, background restore and DPMS settling.

use super::*;

impl LockLoop {
    /// Applies a phase the screensaver entered on idle time.
    pub(super) fn enter(&mut self, runtime: &mut SurfaceRuntime, phase: Phase, now: Instant) {
        if phase != Phase::Visible {
            self.ui_shown_wanted = false;
            self.ui_visibility_dirty = true;
        }
        match phase {
            Phase::RibbonsActive => {
                self.frames = Some(
                    self.surfaces
                        .iter()
                        .map(|surface| {
                            RibbonFrames::new(
                                surface.rect.width.max(1) as u32,
                                surface.rect.height.max(1) as u32,
                                &self.settings.saver,
                                now,
                            )
                        })
                        .collect(),
                );
                // The full-root coverage surface sits behind the per-output
                // surfaces. Keep it opaque black without rendering a second
                // animation into the same visible pixels every frame.
                keep_lock_step("set screensaver coverage", || {
                    set_saver_coverage(runtime, self.fallback.as_ref())
                });
                let pixels = self
                    .surfaces
                    .iter()
                    .map(|surface| {
                        u64::from(surface.rect.width.max(1) as u32)
                            * u64::from(surface.rect.height.max(1) as u32)
                    })
                    .sum::<u64>();
                self.frame_pacer
                    .interval
                    .set(crate::ribbons::frame_interval(pixels));
                self.next_frame = now;
                // An obscured window gets no frames; the uncover path starts the cadence again.
                self.frame_pacer.set_running(!self.obscured);
            }
            Phase::DisplayOff => {
                self.frame_pacer.set_running(false);
                if self.frames.take().is_some() {
                    self.restore_background(runtime);
                }
                // A DPMS-on retry left from an earlier wake must not undo this intended power-off.
                self.display_on_pending = false;
                self.set_display_retry_deadline(None);
                // Fail open on the display only: a refused DPMS call leaves the screen on, still locked.
                self.session.borrow_mut().set_display_power(false);
            }
            Phase::Visible => {}
        }
    }

    /// Points the reactor's one-shot saver deadline at the next phase change, or clears it
    /// when none is pending. Called after every full turn, so input resets and phase
    /// entries re-derive the deadline from the counters they just updated.
    pub(super) fn arm_saver_deadline(&self, now: Instant) {
        if let Some(deadline) = self.saver_deadline.as_ref() {
            deadline.set(self.saver.time_to_next_phase().map(|left| now + left));
        }
    }

    /// True once the armed saver deadline has passed; the reactor wakes the loop for it.
    pub(super) fn saver_due(&self, now: Instant) -> bool {
        self.saver_deadline
            .as_ref()
            .and_then(WakeDeadline::get)
            .is_some_and(|at| now >= at)
    }

    /// Retries DPMS on until the server accepts it. While the server refuses, attempts are spaced by
    /// [`DISPLAY_RETRY_INTERVAL`]: the reactor deadline is armed for the next attempt, and every
    /// attempt consumes it, so a refused display never turns every reactor cycle into a full turn.
    /// A refused call is logged once, never fatal.
    pub(super) fn settle_display(&mut self, now: Instant) {
        if !self.display_on_pending {
            self.set_display_retry_deadline(None);
            return;
        }
        if !display_retry_due(self.display_retry_last, now) {
            self.set_display_retry_deadline(display_retry_deadline(self.display_retry_last));
            return;
        }
        self.display_retry_last = Some(now);
        self.set_display_retry_deadline(None);
        if self.session.borrow_mut().set_display_power(true) {
            self.display_on_pending = false;
        } else {
            // Report the first refusal only, not one line per attempt.
            static WARNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
            if WARNED.set(()).is_ok() {
                flamewm_api::diag_eprintln!(
                    "flamewm-lock: display power on refused, retrying every 250 ms"
                );
            }
            self.set_display_retry_deadline(display_retry_deadline(self.display_retry_last));
        }
    }

    /// Points the reactor's DPMS retry deadline at `at`; `None` clears it. No-op before the reactor exists.
    pub(super) fn set_display_retry_deadline(&self, at: Option<Instant>) {
        if let Some(deadline) = self.display_retry_at.as_ref() {
            deadline.set(at);
        }
    }

    /// Records whether every lock window is fully obscured. While obscured the frame cadence is
    /// parked: the reactor gets no frame wake and no frame is rendered into a hidden window. The
    /// screensaver phase timers are unaffected, so `DisplayOff` still arrives on schedule. On uncover
    /// the next frame is due at once, so the first frame after the uncover is a catch-up frame.
    pub(super) fn set_obscured(&mut self, obscured: bool, now: Instant) {
        if self.obscured == obscured {
            return;
        }
        self.obscured = obscured;
        if obscured {
            self.frame_pacer.set_running(false);
        } else if self.saver.phase() == Phase::RibbonsActive && self.frames.is_some() {
            self.next_frame = now;
            self.frame_pacer.set_running(true);
        }
    }

    /// Folds queued `VisibilityNotify` verdicts into the per-window table, drops windows that are no
    /// longer lock windows, and parks the cadence only when ALL lock windows (the full-root coverage
    /// window included) are fully obscured. A window with no verdict counts as visible, so an
    /// unknown window never parks the cadence. One visible monitor keeps Ribbons running.
    pub(super) fn apply_visibility(&mut self, verdicts: Vec<(SurfaceHandle, bool)>, now: Instant) {
        for (handle, obscured) in verdicts {
            match self
                .obscured_windows
                .iter()
                .position(|(seen, _)| *seen == handle)
            {
                Some(index) => self.obscured_windows[index].1 = obscured,
                None => self.obscured_windows.push((handle, obscured)),
            }
        }
        let windows = self.lock_window_handles();
        self.obscured_windows
            .retain(|(handle, _)| windows.contains(handle));
        let all_obscured = !windows.is_empty()
            && windows.iter().all(|window| {
                self.obscured_windows
                    .iter()
                    .any(|(seen, obscured)| seen == window && *obscured)
            });
        self.set_obscured(all_obscured, now);
    }

    /// Every window the lock owns: the coverage window and each output window.
    fn lock_window_handles(&self) -> Vec<SurfaceHandle> {
        self.fallback
            .iter()
            .chain(self.surfaces.iter())
            .map(|surface| surface.handle)
            .collect()
    }

    /// Renders the next Ribbons frame into the background when one is due.
    /// A failed frame keeps the previous background; `next_frame` already moved on, so the
    /// next due frame retries.
    pub(super) fn animate(&mut self, runtime: &mut SurfaceRuntime, now: Instant) {
        if self.saver.phase() != Phase::RibbonsActive {
            // No frame is due outside the ribbons phase. Stopping the cadence also clears a deadline
            // left in the past, which would otherwise keep the reactor on a zero timeout.
            self.frame_pacer.set_running(false);
            return;
        }
        if self.obscured || now < self.next_frame {
            return;
        }
        let Some(frames) = self.frames.as_mut() else {
            // Frames were dropped (output rebuild) while the phase stayed RibbonsActive. Nothing
            // can be drawn, so the cadence must stop here instead of waking the reactor at frame rate.
            self.frame_pacer.set_running(false);
            return;
        };
        self.next_frame = now + self.frame_pacer.interval.get();
        keep_lock_step("animate lock background", || {
            update_animated_backgrounds(runtime, &self.surfaces, frames, now)
        });
    }

    pub(super) fn restore_background(&mut self, runtime: &mut SurfaceRuntime) {
        settle(
            &mut self.background_stale,
            "lock background restore",
            || restore_surface_backgrounds(runtime, &self.surfaces, self.fallback.as_ref()),
        );
    }

    /// Re-applies the wallpaper while a failed restore is pending. Not called during Ribbons.
    pub(super) fn retry_background_restore(&mut self, runtime: &mut SurfaceRuntime) {
        if self.background_stale {
            self.restore_background(runtime);
        }
    }
}

/// Spacing between DPMS-on attempts while the server keeps refusing them.
pub(super) const DISPLAY_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// Whether a DPMS-on attempt may run at `now`. `None` (never tried, or reset by input) is due at once.
#[must_use]
pub(super) fn display_retry_due(last_attempt: Option<Instant>, now: Instant) -> bool {
    last_attempt.is_none_or(|last| now.saturating_duration_since(last) >= DISPLAY_RETRY_INTERVAL)
}

/// Reactor deadline for the attempt after `last_attempt`; `None` when no attempt has run yet.
#[must_use]
pub(super) fn display_retry_deadline(last_attempt: Option<Instant>) -> Option<Instant> {
    last_attempt.map(|last| last + DISPLAY_RETRY_INTERVAL)
}

#[cfg(test)]
mod display_retry_tests {
    use super::*;

    #[test]
    fn first_attempt_and_input_reset_are_due_at_once() {
        assert!(display_retry_due(None, Instant::now()));
    }

    #[test]
    fn refused_attempts_are_spaced_by_the_interval() {
        let last = Instant::now();
        assert!(!display_retry_due(Some(last), last));
        assert!(!display_retry_due(
            Some(last),
            (last + DISPLAY_RETRY_INTERVAL)
                .checked_sub(Duration::from_millis(1))
                .expect("retry interval exceeds one millisecond")
        ));
        assert!(display_retry_due(Some(last), last + DISPLAY_RETRY_INTERVAL));
        assert!(display_retry_due(Some(last), last + Duration::from_secs(5)));
    }

    #[test]
    fn deadline_is_the_next_due_instant() {
        let last = Instant::now();
        assert_eq!(display_retry_deadline(None), None);
        let at = display_retry_deadline(Some(last)).expect("deadline after an attempt");
        assert_eq!(at, last + DISPLAY_RETRY_INTERVAL);
        // Waking exactly at the deadline must find the attempt due, or the reactor would idle past it.
        assert!(display_retry_due(Some(last), at));
    }
}
