//! Pure direct-scanout veto for overlays (remaster G28, G31). `drm/mod.rs` `scanout_eligible` already
//! vetoes the switcher (`no_switcher_overlay`). Every other surface that is drawn above a fullscreen
//! window outside the plane it scans out, or that changes the pixels the buffer shows, must drop the
//! frame to composition. KWin's equivalent is `Effect::blocksDirectScanout` (plugins/blur) checked in
//! scene/workspacescene.cpp, which vetoes scanout for any effect that paints over the window.
#![cfg_attr(not(test), allow(dead_code))] // wiring hunk H3 in docs/fusion/vendor-fullscreen-scout.md

/// Overlay state on one output, gathered by the caller from shell, layer map and popups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Overlays {
    pub switcher_open: bool,
    pub lock_cover_active: bool,
    /// A layer-shell surface on the top or overlay layer that intersects this output.
    pub top_layer_intersects: bool,
    /// A notification or OSD surface is mapped on this output.
    pub notification_or_osd: bool,
    /// A menu, tooltip or combo popup is visible on this output.
    pub popup_visible: bool,
}

/// The first reason scanout must fall back to composition, or `None` when none applies.
/// Order is fixed so the reason logged for a frame is stable.
#[must_use]
pub fn veto_reason(overlays: Overlays) -> Option<&'static str> {
    if overlays.switcher_open {
        return Some("switcher_overlay");
    }
    if overlays.lock_cover_active {
        return Some("lock_cover");
    }
    if overlays.top_layer_intersects {
        return Some("top_layer_overlay");
    }
    if overlays.notification_or_osd {
        return Some("notification_overlay");
    }
    if overlays.popup_visible {
        return Some("popup_overlay");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_overlay_keeps_scanout() {
        assert_eq!(veto_reason(Overlays::default()), None);
    }

    #[test]
    fn each_overlay_vetoes_with_its_own_reason() {
        let cases = [
            (
                Overlays {
                    switcher_open: true,
                    ..Overlays::default()
                },
                "switcher_overlay",
            ),
            (
                Overlays {
                    lock_cover_active: true,
                    ..Overlays::default()
                },
                "lock_cover",
            ),
            (
                Overlays {
                    top_layer_intersects: true,
                    ..Overlays::default()
                },
                "top_layer_overlay",
            ),
            (
                Overlays {
                    notification_or_osd: true,
                    ..Overlays::default()
                },
                "notification_overlay",
            ),
            (
                Overlays {
                    popup_visible: true,
                    ..Overlays::default()
                },
                "popup_overlay",
            ),
        ];
        for (overlays, reason) in cases {
            assert_eq!(veto_reason(overlays), Some(reason));
        }
    }

    #[test]
    fn switcher_is_reported_first_when_several_apply() {
        let all = Overlays {
            switcher_open: true,
            lock_cover_active: true,
            top_layer_intersects: true,
            notification_or_osd: true,
            popup_visible: true,
        };
        assert_eq!(veto_reason(all), Some("switcher_overlay"));
    }
}
