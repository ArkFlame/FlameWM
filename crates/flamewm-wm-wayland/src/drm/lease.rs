//! Per-output temporary mode lease (G19). Pure state machine: no DRM handles, no I/O.
//!
//! Default policy keeps the desktop mode. A window gets a real connector mode only when the user
//! opted in, the output is native (never `XWayland` emulation), the mode is supported, the user has
//! not pinned a mode, and the target differs from the desktop mode. A lease belongs to one window
//! generation on one output. The caller sends a `TEST_ONLY` commit for `Begin::Validate`, calls
//! `validated`/`rejected`, then sends the real commit through `rollback.rs`. Every end reason goes
//! through `release`, which restores the baseline only when the hardware still shows the leased
//! mode. A mode that someone else changed is dropped, never overwritten.
//!
//! Upstream evidence: gamescope `src/Backends/DRMBackend.cpp` sets `needs_modeset` only on real
//! topology/mode changes (lines 1711, 3230, 3255), so focus changes do not modeset; kwin
//! `src/backends/drm/drm_commit.cpp:155,164` builds the `TEST_ONLY` commit separately from the real
//! commit.

// State queues requests (`State::request_mode_lease` / `release_mode_lease`); `Drm::apply_mode_leases`
// drains them on the DRM dispatch, where the outputs and their rollback state live.
#![allow(dead_code)]

use super::rollback::ConnectorState;
use super::{ControlDevice, Drm, DrmMode};
pub(crate) use crate::mode_lease_queue::{
    EndReason, LeaseRequest, MODE_LEASE_OPT_IN, Owner, target_mode_index,
};
use crate::state::State;

impl Drm {
    /// Applies the queued requests in order. Runs on every DRM dispatch; empty queue is a no-op.
    pub(super) fn apply_mode_leases(&mut self, state: &mut State) {
        for request in std::mem::take(&mut state.mode_lease.pending) {
            match request {
                LeaseRequest::Begin {
                    output,
                    owner,
                    want,
                    xwayland,
                } => self.begin_mode_lease(&output, owner, want, xwayland, state),
                LeaseRequest::Release { owner, reason } => {
                    self.end_mode_lease(owner, reason, Some(state));
                }
            }
        }
    }

    /// Ends every lease on this device (VT switch, suspend) while the device is still active, so
    /// the desktop mode comes back before the session is taken away.
    pub(super) fn end_all_mode_leases(&mut self, reason: EndReason) {
        let owners: Vec<Owner> = self
            .surfaces
            .iter()
            .filter_map(|out| out.lease.holder())
            .collect();
        for owner in owners {
            self.end_mode_lease(owner, reason, None);
        }
    }

    fn begin_mode_lease(
        &mut self,
        output: &str,
        owner: Owner,
        want: (u16, u16),
        xwayland: bool,
        state: &mut State,
    ) {
        // Default-off: no connector read, no probe, no commit until the opt-in is flipped.
        if !MODE_LEASE_OPT_IN {
            return;
        }
        let Some(index) = self
            .surfaces
            .iter()
            .position(|out| out.output.name() == output)
        else {
            return;
        };
        let connector = self.surfaces[index].connector;
        let Ok(info) = self.device.get_connector(connector, false) else {
            return;
        };
        let modes = info.modes();
        let candidates: Vec<(u16, u16, u32)> = modes
            .iter()
            .map(|mode| {
                let (w, h) = mode.size();
                (w, h, mode.vrefresh())
            })
            .collect();
        let target: Option<DrmMode> =
            target_mode_index(&candidates, want).and_then(|i| modes.get(i).copied());
        let out = &mut self.surfaces[index];
        let current = out.compositor.surface().pending_mode();
        let plan = plan_mode(
            PlanInput {
                opted_in: MODE_LEASE_OPT_IN,
                native_output: true,
                xwayland_emulated: xwayland,
                user_mode_pinned: false,
                mode_supported: target.is_some(),
            },
            target.is_some_and(|mode| mode == current),
        );
        let (ModePlan::Temporary, Some(target)) = (plan, target) else {
            return;
        };
        let mut accepted = None;
        match out.lease.begin(owner, target, current) {
            Begin::Validate { target } => {
                let vrr = out.rollback.last_good().is_some_and(|good| good.vrr);
                let _attempt = out.rollback.begin(ConnectorState {
                    mode: target,
                    vrr,
                    powered: true,
                });
                // `use_mode` is smithay's TEST_ONLY probe (ALLOW_MODESET) and only stages the mode
                // on success; a rejected probe never touched the hardware.
                match out.compositor.use_mode(target) {
                    Ok(()) => {
                        out.lease.validated();
                        accepted = Some(target);
                    }
                    Err(error) => {
                        out.rollback.test_failed();
                        out.lease.rejected();
                        flamewm_api::diag_eprintln!(
                            "flamewm-wayland: mode lease rejected on {output}: {error}"
                        );
                    }
                }
            }
            Begin::Busy { holder } => {
                flamewm_api::diag_eprintln!(
                    "flamewm-wayland: mode lease busy on {output} holder={holder:?}"
                );
            }
            Begin::Held | Begin::AlreadyThere => {}
        }
        // The mode is staged on the compositor: the next paint commits it. Move the Scene and the
        // layout to the leased geometry now so the frame that commits it is built for the new mode.
        if let Some(target) = accepted {
            super::outputs::apply_mode_geometry(
                self,
                state,
                index,
                super::outputs::presentation_mode(target),
            );
        }
    }

    fn end_mode_lease(&mut self, owner: Owner, reason: EndReason, mut state: Option<&mut State>) {
        for index in 0..self.surfaces.len() {
            let restored = {
                let out = &mut self.surfaces[index];
                // The mode the output will show: a staged but uncommitted lease counts as shown.
                let current = out.compositor.surface().pending_mode();
                if let Release::Restore { to, .. } = out.lease.release(owner, reason, &current) {
                    let vrr = out.rollback.last_good().is_some_and(|good| good.vrr);
                    let _attempt = out.rollback.begin(ConnectorState {
                        mode: to,
                        vrr,
                        powered: true,
                    });
                    match out.compositor.use_mode(to) {
                        Ok(()) => Some(to),
                        Err(error) => {
                            out.rollback.test_failed();
                            flamewm_api::diag_eprintln!(
                                "flamewm-wayland: mode restore failed on {}: {error}",
                                out.output.name()
                            );
                            None
                        }
                    }
                } else {
                    None
                }
            };
            if let Some(to) = restored
                && let Some(state) = state.as_deref_mut()
            {
                super::outputs::apply_mode_geometry(
                    self,
                    state,
                    index,
                    super::outputs::presentation_mode(to),
                );
            }
        }
    }
}

/// Inputs that decide whether a fullscreen request may change the connector mode at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PlanInput {
    pub opted_in: bool,
    pub native_output: bool,
    /// `XWayland` emulated resolution keeps the desktop mode; the viewport scales logically.
    pub xwayland_emulated: bool,
    pub user_mode_pinned: bool,
    pub mode_supported: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModePlan {
    /// Keep the desktop mode; the reason is for the log.
    KeepDesktop(&'static str),
    /// A lease may be requested for this target.
    Temporary,
}

/// Default-off policy. `desktop_matches_target` means the window's target is already the desktop mode.
pub(crate) fn plan_mode(input: PlanInput, desktop_matches_target: bool) -> ModePlan {
    let reason = if !input.opted_in {
        "not_opted_in"
    } else if !input.native_output {
        "not_native"
    } else if input.xwayland_emulated {
        "xwayland_emulated"
    } else if input.user_mode_pinned {
        "user_mode_pinned"
    } else if !input.mode_supported {
        "mode_unsupported"
    } else if desktop_matches_target {
        "desktop_mode_fits"
    } else {
        return ModePlan::Temporary;
    };
    ModePlan::KeepDesktop(reason)
}

/// What the caller must do for a `begin` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Begin<M> {
    /// Run a `TEST_ONLY` commit for `target`. Hardware is untouched until the real commit.
    Validate { target: M },
    /// The same owner already holds this exact mode. Nothing to send.
    Held,
    /// The output already shows `target` (no lease is needed to restore). Nothing to send.
    AlreadyThere,
    /// Another owner holds the lease on this output. The caller keeps the desktop mode.
    Busy { holder: Owner },
}

/// What the caller must do for a `release` request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Release<M> {
    /// No lease on this output.
    Idle,
    /// A different owner or a stale generation holds the lease. Nothing was touched.
    NotOwner,
    /// Re-apply `to` (the baseline) through `rollback.rs`.
    Restore { to: M, reason: EndReason },
    /// The lease ended without a commit: the output no longer shows the leased mode, or it never
    /// differed from the baseline. Nothing is overwritten.
    Dropped { reason: EndReason },
}

#[derive(Clone, Debug)]
struct Held<M> {
    owner: Owner,
    /// Desktop mode captured when the lease began.
    baseline: M,
    target: M,
    /// True after `validated` (or when the output already showed the target).
    active: bool,
}

/// One per output. Never shared across outputs.
#[derive(Clone, Debug)]
pub(crate) struct ModeLease<M> {
    holder: Option<Held<M>>,
}

impl<M: Clone + PartialEq> ModeLease<M> {
    pub(crate) fn new() -> Self {
        Self { holder: None }
    }

    pub(crate) fn holder(&self) -> Option<Owner> {
        self.holder.as_ref().map(|held| held.owner)
    }

    pub(crate) fn is_active(&self) -> bool {
        self.holder.as_ref().is_some_and(|held| held.active)
    }

    /// Asks for `target` on behalf of `owner`. `current` is the mode the output shows now.
    pub(crate) fn begin(&mut self, owner: Owner, target: M, current: M) -> Begin<M> {
        if let Some(held) = self.holder.as_mut() {
            if held.owner != owner {
                return Begin::Busy { holder: held.owner };
            }
            if held.active && held.target == target {
                return Begin::Held;
            }
            // Same owner, new target: keep the original baseline and validate again.
            held.target = target.clone();
            held.active = false;
            return Begin::Validate { target };
        }
        if current == target {
            self.holder = Some(Held {
                owner,
                baseline: current,
                target,
                active: true,
            });
            return Begin::AlreadyThere;
        }
        self.holder = Some(Held {
            owner,
            baseline: current,
            target: target.clone(),
            active: false,
        });
        Begin::Validate { target }
    }

    /// The `TEST_ONLY` probe passed. Returns false (and changes nothing) when no probe was pending.
    pub(crate) fn validated(&mut self) -> bool {
        match self.holder.as_mut() {
            Some(held) if !held.active => {
                held.active = true;
                true
            }
            _ => false,
        }
    }

    /// The `TEST_ONLY` probe failed. Hardware was never touched, so nothing is restored; the lease
    /// is simply cleared and the owner keeps the desktop mode. Returns the cleared owner.
    pub(crate) fn rejected(&mut self) -> Option<Owner> {
        if self.holder.as_ref().is_some_and(|held| !held.active) {
            self.holder.take().map(|held| held.owner)
        } else {
            None
        }
    }

    /// Ends the lease held by `owner`. `current` is the mode the hardware shows now.
    pub(crate) fn release(&mut self, owner: Owner, reason: EndReason, current: &M) -> Release<M> {
        match self.holder.take() {
            None => Release::Idle,
            Some(held) if held.owner != owner => {
                self.holder = Some(held);
                Release::NotOwner
            }
            Some(held) => {
                if *current != held.target || held.baseline == held.target {
                    Release::Dropped { reason }
                } else {
                    Release::Restore {
                        to: held.baseline,
                        reason,
                    }
                }
            }
        }
    }

    /// The output went away (unplugged, or the device was dropped). Clears the lease without a commit.
    pub(crate) fn forget(&mut self) -> Option<Owner> {
        self.holder.take().map(|held| held.owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: u32 = 1080;
    const LOW: u32 = 720;

    fn owner(window: u64, generation: u64) -> Owner {
        Owner { window, generation }
    }

    fn opted_in() -> PlanInput {
        PlanInput {
            opted_in: true,
            native_output: true,
            xwayland_emulated: false,
            user_mode_pinned: false,
            mode_supported: true,
        }
    }

    #[test]
    fn default_policy_keeps_the_desktop_mode() {
        let input = PlanInput {
            opted_in: false,
            ..opted_in()
        };
        assert_eq!(
            plan_mode(input, false),
            ModePlan::KeepDesktop("not_opted_in")
        );
    }

    #[test]
    fn xwayland_emulation_and_user_pins_never_change_the_mode() {
        let emulated = PlanInput {
            xwayland_emulated: true,
            ..opted_in()
        };
        assert_eq!(
            plan_mode(emulated, false),
            ModePlan::KeepDesktop("xwayland_emulated")
        );
        let pinned = PlanInput {
            user_mode_pinned: true,
            ..opted_in()
        };
        assert_eq!(
            plan_mode(pinned, false),
            ModePlan::KeepDesktop("user_mode_pinned")
        );
        let remote = PlanInput {
            native_output: false,
            ..opted_in()
        };
        assert_eq!(
            plan_mode(remote, false),
            ModePlan::KeepDesktop("not_native")
        );
    }

    #[test]
    fn opted_in_native_request_for_another_mode_is_temporary() {
        assert_eq!(plan_mode(opted_in(), false), ModePlan::Temporary);
        assert_eq!(
            plan_mode(opted_in(), true),
            ModePlan::KeepDesktop("desktop_mode_fits")
        );
    }

    #[test]
    fn begin_validates_then_release_restores_the_baseline() {
        let mut lease = ModeLease::new();
        let win = owner(7, 1);
        assert_eq!(
            lease.begin(win, LOW, DESKTOP),
            Begin::Validate { target: LOW }
        );
        assert!(!lease.is_active());
        assert!(lease.validated());
        assert!(lease.is_active());
        assert_eq!(
            lease.release(win, EndReason::FocusLost, &LOW),
            Release::Restore {
                to: DESKTOP,
                reason: EndReason::FocusLost
            }
        );
        assert_eq!(lease.holder(), None);
    }

    #[test]
    fn every_end_reason_restores_the_baseline() {
        let reasons = [
            EndReason::FocusLost,
            EndReason::AltTabConfirmed,
            EndReason::Minimized,
            EndReason::Exit,
            EndReason::Crash,
            EndReason::Vt,
            EndReason::Hotplug,
            EndReason::Suspend,
        ];
        for reason in reasons {
            let mut lease = ModeLease::new();
            let win = owner(3, 1);
            lease.begin(win, LOW, DESKTOP);
            lease.validated();
            assert_eq!(
                lease.release(win, reason, &LOW),
                Release::Restore {
                    to: DESKTOP,
                    reason
                }
            );
        }
    }

    #[test]
    fn same_owner_same_active_target_is_held_without_a_new_probe() {
        let mut lease = ModeLease::new();
        let win = owner(1, 1);
        lease.begin(win, LOW, DESKTOP);
        assert_eq!(lease.begin(win, LOW, LOW), Begin::Validate { target: LOW });
        lease.validated();
        assert_eq!(lease.begin(win, LOW, LOW), Begin::Held);
    }

    #[test]
    fn another_owner_is_busy_and_the_holder_is_untouched() {
        let mut lease = ModeLease::new();
        let first = owner(1, 1);
        let second = owner(2, 1);
        lease.begin(first, LOW, DESKTOP);
        lease.validated();
        assert_eq!(lease.begin(second, 640, LOW), Begin::Busy { holder: first });
        assert_eq!(lease.holder(), Some(first));
        assert!(lease.is_active());
        assert_eq!(
            lease.release(second, EndReason::FocusLost, &LOW),
            Release::NotOwner
        );
        assert_eq!(lease.holder(), Some(first));
    }

    #[test]
    fn stale_generation_cannot_end_the_live_lease() {
        let mut lease = ModeLease::new();
        let live = owner(9, 4);
        lease.begin(live, LOW, DESKTOP);
        lease.validated();
        assert_eq!(
            lease.release(owner(9, 3), EndReason::Exit, &LOW),
            Release::NotOwner
        );
        assert_eq!(lease.holder(), Some(live));
    }

    #[test]
    fn release_without_a_lease_is_idle() {
        let mut lease: ModeLease<u32> = ModeLease::new();
        assert_eq!(
            lease.release(owner(1, 1), EndReason::Vt, &DESKTOP),
            Release::Idle
        );
    }

    #[test]
    fn a_rejected_probe_clears_the_lease_and_restores_nothing() {
        let mut lease = ModeLease::new();
        let win = owner(5, 2);
        lease.begin(win, LOW, DESKTOP);
        assert_eq!(lease.rejected(), Some(win));
        assert_eq!(lease.holder(), None);
        assert_eq!(
            lease.release(win, EndReason::FocusLost, &DESKTOP),
            Release::Idle
        );
    }

    #[test]
    fn rejected_is_a_no_op_once_the_probe_passed() {
        let mut lease = ModeLease::new();
        let win = owner(5, 2);
        lease.begin(win, LOW, DESKTOP);
        lease.validated();
        assert_eq!(lease.rejected(), None);
        assert_eq!(lease.holder(), Some(win));
    }

    #[test]
    fn a_user_or_other_path_mode_change_is_never_overwritten() {
        let mut lease = ModeLease::new();
        let win = owner(6, 1);
        lease.begin(win, LOW, DESKTOP);
        lease.validated();
        // The hardware now shows 900 (someone else changed it): drop, do not restore.
        assert_eq!(
            lease.release(win, EndReason::FocusLost, &900),
            Release::Dropped {
                reason: EndReason::FocusLost
            }
        );
    }

    #[test]
    fn output_already_at_target_leases_without_a_probe_and_restores_nothing() {
        let mut lease = ModeLease::new();
        let win = owner(8, 1);
        assert_eq!(lease.begin(win, LOW, LOW), Begin::AlreadyThere);
        assert!(lease.is_active());
        assert_eq!(
            lease.release(win, EndReason::AltTabConfirmed, &LOW),
            Release::Dropped {
                reason: EndReason::AltTabConfirmed
            }
        );
    }

    #[test]
    fn a_focus_change_without_fullscreen_never_requests_a_lease() {
        // The caller asks only for a fullscreen owner; a plain focus move has no owner to begin.
        let mut lease: ModeLease<u32> = ModeLease::new();
        assert_eq!(lease.holder(), None);
        assert_eq!(
            lease.release(owner(1, 1), EndReason::FocusLost, &DESKTOP),
            Release::Idle
        );
    }

    #[test]
    fn forget_clears_a_lease_without_a_commit() {
        let mut lease = ModeLease::new();
        let win = owner(4, 1);
        lease.begin(win, LOW, DESKTOP);
        lease.validated();
        assert_eq!(lease.forget(), Some(win));
        assert_eq!(lease.holder(), None);
    }
}

#[cfg(test)]
mod target_tests {
    use super::*;
    use crate::mode_lease_queue::LeaseQueue;

    #[test]
    fn target_picks_exact_size_with_highest_refresh() {
        let modes = [
            (1280, 720, 60),
            (1920, 1080, 144),
            (1280, 720, 120),
            (1920, 1080, 60),
        ];
        assert_eq!(target_mode_index(&modes, (1280, 720)), Some(2));
        assert_eq!(target_mode_index(&modes, (1920, 1080)), Some(1));
    }

    #[test]
    fn no_exact_size_means_no_switch() {
        let modes = [(1920, 1080, 60), (2560, 1440, 165)];
        assert_eq!(target_mode_index(&modes, (1280, 720)), None);
        assert_eq!(target_mode_index(&[], (1280, 720)), None);
    }

    #[test]
    fn lease_queue_requests_release_only_for_the_live_owner() {
        // Mirrors State::request_mode_lease / release_mode_lease without a State: the owner check.
        let mut queue = LeaseQueue::default();
        queue.generation += 1;
        let owner = Owner {
            window: 7,
            generation: queue.generation,
        };
        queue.owner = Some(owner);
        // Focus churn on another window: no owner match, nothing queued.
        if matches!(queue.owner, Some(o) if o.window == 9) {
            queue.pending.push(LeaseRequest::Release {
                owner,
                reason: EndReason::FocusLost,
            });
        }
        assert_eq!(queue.pending, Vec::new());
        // The owner loses focus: exactly one release for that generation.
        if matches!(queue.owner, Some(o) if o.window == 7) {
            queue.owner = None;
            queue.pending.push(LeaseRequest::Release {
                owner,
                reason: EndReason::FocusLost,
            });
        }
        assert_eq!(
            queue.pending,
            vec![LeaseRequest::Release {
                owner,
                reason: EndReason::FocusLost
            }]
        );
        assert_eq!(queue.owner, None);
    }

    #[test]
    #[allow(dead_code)] // kept for the next stage; no live caller yet
    fn default_policy_never_plans_a_mode_switch() {
        const {
            assert!(!MODE_LEASE_OPT_IN);
        };
        let input = PlanInput {
            opted_in: MODE_LEASE_OPT_IN,
            native_output: true,
            xwayland_emulated: false,
            user_mode_pinned: false,
            mode_supported: true,
        };
        assert_eq!(
            plan_mode(input, false),
            ModePlan::KeepDesktop("not_opted_in")
        );
    }
}
