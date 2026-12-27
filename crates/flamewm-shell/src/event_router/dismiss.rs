use super::*;

/// What a release outside the active popup does to the quick-control popups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutsideReleaseDecision {
    /// Not an outside release: the normal routing continues.
    Ignore,
    /// Close the popup; the release is consumed.
    Close,
    /// The tray volume node toggles an open audio popup closed. The release is
    /// consumed, so the same click cannot reopen it on this turn.
    ToggleTrayVolumeClosed,
}

/// Pure decision for release handling. Non-Escape keyboard releases never
/// close popups (Escape is handled before this point). A release on the tray
/// volume node is an outside release for the popup, but only closes an open
/// audio popup; with no audio popup open it falls through to the open path.
pub(crate) fn outside_release_decision(
    action: &str,
    is_release: bool,
    is_keyboard: bool,
    inside: bool,
    audio_popup_open: bool,
) -> OutsideReleaseDecision {
    if !is_release || is_keyboard {
        return OutsideReleaseDecision::Ignore;
    }
    if action != OUTSIDE_RELEASE_ACTION && inside {
        return OutsideReleaseDecision::Ignore;
    }
    if action == TRAY_VOLUME_ACTION {
        return if audio_popup_open {
            OutsideReleaseDecision::ToggleTrayVolumeClosed
        } else {
            OutsideReleaseDecision::Ignore
        };
    }
    OutsideReleaseDecision::Close
}

/// True when an observed root press lands outside every quick popup. `title` is
/// the `WM_NAME` of the top-level window under the pointer.
pub(crate) fn raw_press_is_outside_quick_popups(title: Option<&str>) -> bool {
    !title.is_some_and(is_quick_popup_title)
}
