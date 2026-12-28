//! One lock-loop turn: input wake, key and click dispatch, PAM and power results, and repaint.

use super::*;

/// Work that justifies a full turn. A reactor cycle with none of it must not
/// touch X, the power reducer or the clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TickWork {
    wake: bool,
    clock: bool,
    safety: bool,
    /// The screensaver's one-shot phase deadline has passed.
    saver: bool,
    pending: bool,
}

impl TickWork {
    fn is_noop(self) -> bool {
        !(self.wake || self.clock || self.safety || self.saver || self.pending)
    }
}

/// Whether the grab and stacking safety pass is due at `now`. Kept pure so the idle
/// re-assert gate is testable without an X server.
#[must_use]
fn housekeeping_due(last: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last) >= HOUSEKEEPING
}

/// Attempts per root-size change. They run back to back inside the turn that saw the change, so a
/// failed resize never waits for a later reactor wake and never holds the unlock.
const ROOT_GEOMETRY_ATTEMPTS: u32 = 3;

/// One failed root resize is logged at most once a minute: a pending resize is retried on every turn.
static ROOT_GEOMETRY_LOG: flamewm_api::diag::Throttle =
    flamewm_api::diag::Throttle::new(Duration::from_secs(60));

/// Runs `attempt` until it succeeds, at most `attempts` times (and at least once). Returns the
/// last error when every attempt fails.
fn bounded_attempts(
    attempts: u32,
    mut attempt: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let mut last = attempt();
    for _ in 1..attempts {
        if last.is_ok() {
            break;
        }
        last = attempt();
    }
    last
}

impl LockLoop {
    /// One loop turn: wake the screen on input (consuming it), apply keys, clicks,
    /// PAM and power results, animate the screensaver, keep the grabs and stacking,
    /// then repaint only when the projected content changed. Reactor cycles with no
    /// new wake and no pending work end before any native or clock sampling.
    pub(super) fn tick(&mut self, runtime: &mut SurfaceRuntime) -> Result<(), String> {
        if let Some(size) = runtime.take_root_geometry_changed() {
            self.pending_root_geometry = Some(size);
        }
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_tick);
        let input_wakes = self.input_wakes.get();
        let reactor_wakes = self.reactor_wakes.get();
        let work = TickWork {
            wake: self.wakes.is_new(input_wakes, reactor_wakes),
            clock: self.clock_due.replace(false),
            safety: self.safety_due.replace(false),
            saver: self.saver_due(now),
            pending: self.pending_work(now),
        };
        if work.is_noop() {
            // Keep `last_tick`: the next full turn folds this idle span into `elapsed`.
            return Ok(());
        }
        let input_wake = self.wakes.input_is_new(input_wakes);
        self.wakes.commit(input_wakes, reactor_wakes);
        self.last_tick = now;
        // Before the keys: an Escape that arrives at the threshold cancels the attempt that just
        // became "Still checking", so the status must move first.
        self.state.tick(now);
        let handles_before: Vec<_> = self.surfaces.iter().map(|surface| surface.handle).collect();

        if let Some((width, height)) = self.pending_root_geometry.take() {
            // Resolved inside this turn, so the authentication outcome below is not held back. A resize
            // that still fails after its bounded attempts stays pending: the next turn (the safety timer
            // or the next wake) retries it, so the lock coverage catches up with the root.
            if let Err(error) = bounded_attempts(ROOT_GEOMETRY_ATTEMPTS, || {
                self.refresh_root_geometry(runtime, width, height)
            }) {
                self.pending_root_geometry = Some((width, height));
                if ROOT_GEOMETRY_LOG.admit(now).is_some() {
                    flamewm_api::diag_eprintln!(
                        "flamewm-lock: root {width}x{height} not applied after {attempts} attempts, retrying: {error}",
                        attempts = ROOT_GEOMETRY_ATTEMPTS
                    );
                }
            }
        }
        self.apply_control_signals();
        // Monitor reprojection waits for the root resize, as the root is the coverage the monitors sit on.
        if self.pending_root_geometry.is_none()
            && let Some(snapshot) = self.pending_display_snapshot.take()
        {
            self.apply_display_snapshot(runtime, &snapshot);
        }
        // A rebuilt surface set is new windows whose visibility is not known yet. The old verdicts
        // described destroyed windows, so drop them; otherwise a latched "obscured" parks the
        // Ribbons cadence on the new windows until some unrelated uncover arrives. Verdicts already
        // queued in the inbox are kept: they are applied below and pruned to the live window set.
        let handles_now: Vec<_> = self.surfaces.iter().map(|surface| surface.handle).collect();
        if handles_now != handles_before {
            self.obscured_windows.clear();
            self.set_obscured(false, now);
        }
        self.sync_live_settings(runtime);

        // XQueryPointer reads the socket into Xlib's queue. Input now wakes the reactor
        // through the X descriptor, so sample it only for an input wake or a safety pass:
        // an empty tick no longer makes a round trip or hides pending events.
        let pointer = (work.wake && input_wake) || work.safety;
        let pointer = pointer.then(|| self.session.borrow().pointer()).flatten();
        let mut batch = std::mem::take(&mut *self.keys.borrow_mut());
        let clicks = std::mem::take(&mut *self.clicks.borrow_mut());
        let moved = matches!((pointer, self.last_pointer),
            (Some(current), Some(previous)) if current.moved_or_buttons_changed(&previous));
        if let Some(state) = pointer {
            self.caps_lock = state.caps_lock();
            self.last_pointer = Some(state);
        }
        let activity =
            self.input_activity.replace(false) || moved || batch.presses > 0 || !clicks.is_empty();
        // Read before the wake: a dark panel lets typing through to the password below.
        let dark_before = self.saver.phase() == Phase::DisplayOff;
        let consumed = if activity {
            self.wake(runtime)
        } else {
            if let Some(phase) = self.saver.tick(elapsed) {
                self.enter(runtime, phase, now);
            }
            false
        };

        while let Ok(event) = self.power_rx.try_recv() {
            self.power_event(event);
        }
        self.power_event(PowerEvent::Tick(elapsed));
        if !consumed {
            for &key in &batch.keys {
                self.key(key, now);
            }
            for name in clicks {
                if let Some(event) = power::ui_action(&name) {
                    self.power_event(event);
                }
            }
        } else if dark_before
            && batch
                .keys
                .iter()
                .any(|&key| input::reaches_password_after_wake(key))
        {
            // The wake from a dark panel consumes the pointer and the wake itself. Typing after it
            // belongs to the password. A power strip left open is closed first, so a blind Enter
            // cannot confirm an action that was set up before the panel went dark.
            self.power_event(PowerEvent::Cancel);
            for &key in &batch.keys {
                if input::reaches_password_after_wake(key) {
                    self.key(key, now);
                }
            }
        }
        wipe_keys(&mut batch.keys);
        while let Ok((attempt, outcome)) = self.outcome_rx.try_recv() {
            crate::pam::retire_probes_after_attempt(outcome);
            if !self.state.attempt_is_current(attempt) {
                // Cancelled or superseded: it may charge the backoff, nothing more.
                self.state.finish_abandoned(outcome, now);
                continue;
            }
            if self.state.finish(outcome, now) {
                self.unlocked = true;
            }
        }
        // Every path below (including the unlock return) must leave the reactor deadline consistent
        // with the authentication state, or a past-due deadline would keep waking the loop.
        self.arm_auth_deadline();
        if self.unlocked {
            // Probe retirement is owned by the lock entry (`run::run`), which already
            // reset the cache in this process. The lock never reads a session probe, so
            // nothing here repopulated it: a second invalidation at teardown would only
            // clear an already-empty cache.
            self.frame_pacer.set_running(false);
            // Unlock returns before settle_display, so a DPMS retry left armed here would
            // stay past-due in the reactor (zero-timeout dispatch) with no consumer. A
            // pending power-on is therefore attempted once now: the session must not stay dark.
            if std::mem::take(&mut self.display_on_pending)
                && !self.session.borrow_mut().set_display_power(true)
            {
                flamewm_api::diag_eprintln!("flamewm-lock: unlocked; display power on refused");
            }
            self.set_display_retry_deadline(None);
            // The password was accepted: a teardown failure must not make `run()` fail, because a
            // supervisor reading a nonzero exit relocks the session the user just opened.
            let destroyed = self.destroy_surfaces(runtime);
            // The surfaces and their copied pixels are gone (destroy_surfaces attempts every
            // surface before returning its first error); release the decoded source rasters
            // whether that error occurred, so they are not kept alive after unlock.
            crate::document::release_wallpaper_caches();
            log_after_unlock("destroy lock surfaces", destroyed);
            return Ok(());
        }
        let verdicts = std::mem::take(&mut *self.visibility_inbox.borrow_mut());
        if !verdicts.is_empty() {
            self.apply_visibility(verdicts, now);
        }
        self.settle_display(now);
        self.sync_ui_visibility(runtime);
        // A refused restore keeps the Ribbons frame up; retried here, never while Ribbons runs.
        if self.saver.phase() != Phase::RibbonsActive {
            self.retry_background_restore(runtime);
        }
        self.animate(runtime, now);
        // The frame cadence lives in the reactor's wake deadline. Re-arm to the next due
        // frame after painting (or after an early wake) so there is no pacer thread to stop.
        self.frame_pacer.arm_next(self.next_frame);
        // Stacking and the grab are safety nets, not per-frame work: at most once a second,
        // while the Ribbons animation wakes this loop at frame rate. Focus and keymap events
        // re-grab immediately through `drain_events`, and a shown or rebuilt surface raises
        // itself.
        if housekeeping_due(self.last_housekeeping, now) {
            self.last_housekeeping = now;
            // A lost grab is retried; the lock is never dropped by a failed retry.
            self.session.borrow_mut().try_grab();
            keep_lock_step("raise lock surfaces", || self.raise_surfaces(runtime));
        }
        // Every full turn re-derives the phase deadline from the counters it just updated.
        self.arm_saver_deadline(Instant::now());
        self.repaint(runtime);
        Ok(())
    }

    /// Points the reactor's still-checking wake at the running attempt's threshold, or clears it when
    /// no attempt is waiting. Once the threshold has been applied the deadline is `None`, so it never
    /// stays past due.
    fn arm_auth_deadline(&self) {
        if let Some(deadline) = self.auth_deadline.as_ref() {
            deadline.set(self.state.still_checking_deadline());
        }
    }

    /// Cheap, side-effect-free state that must be handled on the next full turn. A refused DPMS-on
    /// counts only once its retry is due; until then the reactor deadline wakes the loop.
    fn pending_work(&self, now: Instant) -> bool {
        let keys = self.keys.borrow();
        let clicks = self.clicks.borrow();
        let control = self.control_signals.borrow();
        !keys.keys.is_empty()
            || keys.presses > 0
            || !clicks.is_empty()
            || !control.is_empty()
            || self.state.still_checking_due(now)
            || self.pending_root_geometry.is_some()
            || self.pending_display_snapshot.is_some()
            || !self.visibility_inbox.borrow().is_empty()
            || self.background_stale
            || (self.display_on_pending
                && super::idle::display_retry_due(self.display_retry_last, now))
            || self.ui_visibility_dirty
            || self.live_typography_dirty
            || self.live_background_dirty
            || self.shown.is_none()
            || self.saver.phase() != Phase::Visible
            || self.frames.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_reactor_cycles_are_noops() {
        assert!(TickWork::default().is_noop());
        let idle = TickWork {
            wake: false,
            clock: false,
            safety: false,
            saver: false,
            pending: false,
        };
        assert_eq!(idle, TickWork::default());
        assert!(idle.is_noop());
    }

    #[test]
    fn input_clock_safety_and_pending_state_each_force_a_turn() {
        for work in [
            TickWork {
                wake: true,
                ..TickWork::default()
            },
            TickWork {
                clock: true,
                ..TickWork::default()
            },
            TickWork {
                safety: true,
                ..TickWork::default()
            },
            TickWork {
                saver: true,
                ..TickWork::default()
            },
            TickWork {
                pending: true,
                ..TickWork::default()
            },
        ] {
            assert!(!work.is_noop(), "{work:?} must not be skipped");
        }
    }

    #[test]
    fn idle_safety_turn_still_reasserts_grab_and_stacking() {
        // Idle: no input, no clock edge, no pending work. Only the safety timer wakes the loop.
        let idle_safety = TickWork {
            safety: true,
            ..TickWork::default()
        };
        assert!(
            !idle_safety.is_noop(),
            "the idle safety timer must start a full turn"
        );
        let last = Instant::now();
        assert!(
            !housekeeping_due(last, last + HOUSEKEEPING / 2),
            "grab re-assert is rate-limited inside one housekeeping interval"
        );
        assert!(
            housekeeping_due(last, last + SAFETY_NET),
            "the grab re-assert fires on the idle safety timer"
        );
        assert!(
            SAFETY_NET <= Duration::from_secs(10),
            "the safety net must not be lengthened"
        );
        assert!(SAFETY_NET >= HOUSEKEEPING);
    }

    #[test]
    fn failing_root_geometry_is_attempted_a_bounded_number_of_times() {
        let mut calls = 0;
        let result = bounded_attempts(ROOT_GEOMETRY_ATTEMPTS, || {
            calls += 1;
            Err(format!("failure {calls}"))
        });
        assert_eq!(calls, ROOT_GEOMETRY_ATTEMPTS);
        assert_eq!(result, Err(format!("failure {ROOT_GEOMETRY_ATTEMPTS}")));
    }

    #[test]
    fn root_geometry_attempts_stop_at_the_first_success() {
        let mut calls = 0;
        let result = bounded_attempts(ROOT_GEOMETRY_ATTEMPTS, || {
            calls += 1;
            if calls < 2 {
                Err("busy".to_string())
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 2);
    }

    #[test]
    fn zero_attempts_still_try_once() {
        let mut calls = 0;
        let result = bounded_attempts(0, || {
            calls += 1;
            Ok(())
        });
        assert_eq!(result, Ok(()));
        assert_eq!(calls, 1);
    }
}
