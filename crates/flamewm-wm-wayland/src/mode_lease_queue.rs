//! Fullscreen mode-lease request queue. `State` queues; the DRM dispatch (drm/lease.rs) drains.
//! Ungated so non-`drm` builds compile the State hooks (they only queue, nothing consumes them).

use crate::model::WindowId;
use crate::state::State;

/// Opt-in switch for real temporary modes. Off: every request keeps the desktop mode and sends no
/// commit, so the default path never modesets. No user setting feeds it yet; flip only after a read
/// frame of a mode change is recorded.
#[cfg(feature = "drm")]
pub(crate) const MODE_LEASE_OPT_IN: bool = false;

/// The window (and its generation) that asked for a temporary mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "drm"), allow(dead_code))] // `generation` is read only by the DRM lease
pub(crate) struct Owner {
    pub window: u64,
    /// Bumped each time the window is re-created or re-fullscreened; a stale generation never
    /// matches the live lease.
    pub generation: u64,
}

/// Why a lease ends. Every variant restores the baseline (when the hardware still shows the leased mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndReason {
    FocusLost,
    #[cfg(all(test, feature = "drm"))]
    AltTabConfirmed,
    #[cfg(all(test, feature = "drm"))]
    Minimized,
    Exit,
    #[cfg(all(test, feature = "drm"))]
    Crash,
    /// VT switch: only the DRM session raises it.
    #[cfg(feature = "drm")]
    Vt,
    #[cfg(all(test, feature = "drm"))]
    Hotplug,
    #[cfg(all(test, feature = "drm"))]
    Suspend,
    /// The window left fullscreen while it kept the lease.
    Unfullscreen,
}

/// A request queued by `State` for the DRM dispatch to apply. Non-`drm` builds construct these
/// through the `cfg!(feature = "drm")` guards in `request_mode_lease` and `release_mode_lease`, but
/// never read the fields, so the lint is allowed for the non-`drm` build only.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
pub(crate) enum LeaseRequest {
    /// Fullscreen began on `output`; `want` is the window's own size before fullscreen.
    Begin {
        output: String,
        owner: Owner,
        want: (u16, u16),
        xwayland: bool,
    },
    /// The owner ended; the dispatch releases only the lease `owner` still holds.
    Release { owner: Owner, reason: EndReason },
}

/// State-side bookkeeping: the queue, the live owner (cleared on release) and the generation counter.
#[derive(Debug, Default)]
pub(crate) struct LeaseQueue {
    pub pending: Vec<LeaseRequest>,
    pub owner: Option<Owner>,
    pub generation: u64,
}

/// Index of the mode whose size equals `want` exactly, preferring the highest refresh. `modes` holds
/// `(width, height, vrefresh)`. `None` when no mode has that size, so no mode switch is planned.
#[cfg(feature = "drm")]
pub(crate) fn target_mode_index(modes: &[(u16, u16, u32)], want: (u16, u16)) -> Option<usize> {
    modes
        .iter()
        .enumerate()
        .filter(|(_, (w, h, _))| (*w, *h) == want)
        .max_by_key(|(_, (_, _, hz))| *hz)
        .map(|(index, _)| index)
}

impl State {
    /// Fullscreen began on `window` (a fresh generation). `want` is the window's size before
    /// fullscreen. Default-off: the DRM side decides.
    pub(crate) fn request_mode_lease(&mut self, window: WindowId, output: &str) {
        let want = self
            .model
            .get(window)
            .and_then(|managed| {
                let rect = managed.fullscreen_restore_rect;
                Some((u16::try_from(rect.w).ok()?, u16::try_from(rect.h).ok()?))
            })
            .unwrap_or((0, 0));
        let xwayland = self.x11_window(window).is_some();
        self.mode_lease.generation += 1;
        let owner = Owner {
            window,
            generation: self.mode_lease.generation,
        };
        self.mode_lease.owner = Some(owner);
        // Only the drm dispatch drains `pending`. Without that feature nothing consumes it, so a
        // client toggling fullscreen would grow it without bound: queue only where it is drained.
        if cfg!(feature = "drm") {
            self.mode_lease.pending.push(LeaseRequest::Begin {
                output: output.to_owned(),
                owner,
                want,
                xwayland,
            });
        }
        self.request_redraw();
    }

    /// `window` lost focus, minimised, closed or left fullscreen. Only the window that holds the
    /// live owner queues a release, so ordinary focus churn costs nothing.
    pub(crate) fn release_mode_lease(&mut self, window: WindowId, reason: EndReason) {
        match self.mode_lease.owner {
            Some(owner) if owner.window == window => {
                self.mode_lease.owner = None;
                if cfg!(feature = "drm") {
                    self.mode_lease
                        .pending
                        .push(LeaseRequest::Release { owner, reason });
                }
                self.request_redraw();
            }
            _ => {}
        }
    }
}
