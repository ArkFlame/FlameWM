pub mod audio;
pub mod battery;
pub mod bluetooth;
pub mod media;
pub mod network;

use flamewm_api::system::SystemSnapshot;
use flamewm_shell_core::{StatusPopovers, StatusViews};

/// Page count for a slot grid: at least one page, otherwise rounded up.
/// Shared by the audio and network popovers, which page the same way.
fn ceil_div(total: usize, per_page: usize) -> usize {
    if total == 0 {
        1
    } else {
        total.div_ceil(per_page)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusView {
    pub views: StatusViews,
    pub popovers: StatusPopovers,
}

#[must_use]
pub fn project(snapshot: &SystemSnapshot) -> StatusView {
    StatusView {
        views: views(snapshot),
        popovers: StatusPopovers {
            audio: audio::popover(snapshot),
            media: media::popover(snapshot),
            network: network::popover(snapshot),
        },
    }
}

/// Status icons and visibility only, without the popup models. The taskbar tray
/// projection reads nothing but `views`, so a system snapshot change no longer
/// allocates the network access-point rows and joined media detail string for
/// popovers that may not even be open.
#[must_use]
pub fn views(snapshot: &SystemSnapshot) -> StatusViews {
    // Parity with `from_snapshot_gated` (verified field-by-field): audio and
    // network use identical visible/enabled/muted/icon/label gating and
    // percent clamping, so the core gated constructor is the single source.
    // Media is the one intentional divergence: core shows it whenever the
    // backend is not `Unavailable`, while `media::project` additionally
    // requires `Available` + Playing/Paused (and gates its text on that), so
    // the shell project overrides the core media view.
    let mut views = StatusViews::from_snapshot_gated(snapshot);
    views.media = media::project(snapshot);
    views
}
