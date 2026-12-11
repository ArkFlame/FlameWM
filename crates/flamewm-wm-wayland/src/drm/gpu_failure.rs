//! Pure decision for a runtime cross-GPU DMA-BUF copy failure (GS-3). The caller counts consecutive
//! frames whose cross-GPU import failed (`dmabuf::settle_pending_with_pool` returns that count as
//! `_cross_failures` in `drm/mod.rs`) and asks what to do for one output's route. No DRM, EGL or
//! smithay types appear here, so every rule is unit-tested without a GPU.
//!
//! Wired in `drm/mod.rs` (`Drm::note_cross_copy_failures`, multi-gpu builds only): the per-frame count
//! from `dmabuf::settle_pending_with_pool` is attributed to every DMA-BUF output, and a route that
//! reaches `DMABUF_DOWNGRADE_AFTER` is passed to `device::recover_render` as `Failure::DmaBufCopy`.

use super::gpu_select::CopyPath;

/// Consecutive failing frames before a DMA-BUF route is downgraded to a CPU upload. One failure
/// can be transient; three in a row means the route does not work on this card pair.
pub(crate) const DMABUF_DOWNGRADE_AFTER: u32 = 3;

/// Consecutive failing frames on a CPU-upload route before the render card is re-planned.
pub(crate) const CPU_RECOVER_AFTER: u32 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyFailureAction {
    /// Leave the route as it is.
    Keep,
    /// Turn this DMA-BUF route into a CPU upload (`Failure::DmaBufCopy`). One way only.
    Downgrade,
    /// The CPU upload path also fails: re-plan with `Failure::Card(render)`.
    Recover,
}

/// Decides what one failing route needs. In-place routes perform no copy, so their failures belong
/// to the Glow path and are never a copy action.
#[must_use]
pub(crate) fn copy_failure_action(consecutive_failures: u32, route: CopyPath) -> CopyFailureAction {
    match route {
        CopyPath::InPlace => CopyFailureAction::Keep,
        CopyPath::DmaBuf if consecutive_failures >= DMABUF_DOWNGRADE_AFTER => {
            CopyFailureAction::Downgrade
        }
        CopyPath::DmaBuf => CopyFailureAction::Keep,
        CopyPath::CpuUpload if consecutive_failures >= CPU_RECOVER_AFTER => {
            CopyFailureAction::Recover
        }
        CopyPath::CpuUpload => CopyFailureAction::Keep,
    }
}

/// Advances the consecutive-failure count. A frame with no cross-GPU failure resets it to zero.
#[must_use]
pub(crate) fn next_consecutive(previous: u32, failures_this_frame: u32) -> u32 {
    if failures_this_frame == 0 {
        0
    } else {
        previous.saturating_add(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: [CopyPath; 3] = [CopyPath::InPlace, CopyPath::DmaBuf, CopyPath::CpuUpload];

    #[test]
    fn in_place_route_is_never_a_copy_action() {
        for n in 0..=100 {
            assert_eq!(
                copy_failure_action(n, CopyPath::InPlace),
                CopyFailureAction::Keep
            );
        }
    }

    #[test]
    fn dmabuf_keeps_below_threshold_then_downgrades() {
        for n in 0..DMABUF_DOWNGRADE_AFTER {
            assert_eq!(
                copy_failure_action(n, CopyPath::DmaBuf),
                CopyFailureAction::Keep
            );
        }
        assert_eq!(
            copy_failure_action(DMABUF_DOWNGRADE_AFTER, CopyPath::DmaBuf),
            CopyFailureAction::Downgrade
        );
    }

    #[test]
    fn cpu_upload_keeps_below_threshold_then_recovers() {
        for n in 0..CPU_RECOVER_AFTER {
            assert_eq!(
                copy_failure_action(n, CopyPath::CpuUpload),
                CopyFailureAction::Keep
            );
        }
        assert_eq!(
            copy_failure_action(CPU_RECOVER_AFTER, CopyPath::CpuUpload),
            CopyFailureAction::Recover
        );
    }

    #[test]
    fn only_dmabuf_downgrades_and_only_cpu_recovers() {
        for route in ROUTES {
            for n in 0..=100 {
                let action = copy_failure_action(n, route);
                if action == CopyFailureAction::Downgrade {
                    assert_eq!(route, CopyPath::DmaBuf);
                }
                if action == CopyFailureAction::Recover {
                    assert_eq!(route, CopyPath::CpuUpload);
                }
            }
        }
    }

    #[test]
    fn actions_never_weaken_as_failures_grow() {
        // Monotonic in the failure count: once a route is past its threshold it stays there.
        let rank = |a: CopyFailureAction| match a {
            CopyFailureAction::Keep => 0,
            CopyFailureAction::Downgrade | CopyFailureAction::Recover => 1,
        };
        for route in ROUTES {
            let mut last = 0;
            for n in 0..=100 {
                let now = rank(copy_failure_action(n, route));
                assert!(now >= last, "action weakened at n={n} for {route:?}");
                last = now;
            }
        }
    }

    #[test]
    fn consecutive_count_resets_on_a_clean_frame() {
        let mut n = 0;
        n = next_consecutive(n, 2);
        n = next_consecutive(n, 1);
        assert_eq!(n, 2);
        n = next_consecutive(n, 0);
        assert_eq!(n, 0);
        assert_eq!(next_consecutive(u32::MAX, 5), u32::MAX);
    }
}
