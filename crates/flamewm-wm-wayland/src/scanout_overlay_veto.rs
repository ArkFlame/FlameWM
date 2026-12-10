//! Pure direct-scanout veto for overlays (remaster G28, G31). `drm/mod.rs` `scanout_eligible` already
//! vetoes the switcher (`no_switcher_overlay`). Every other surface that is drawn above a fullscreen
//! window outside the plane it scans out, or that changes the pixels the buffer shows, must drop the
//! frame to composition. KWin's equivalent is `Effect::blocksDirectScanout` (plugins/blur) checked in
//! scene/workspacescene.cpp, which vetoes scanout for any effect that paints over the window.

/// Whether a mapped layer-shell surface, given as its output-local geometry `(x, y, w, h)`, is visible
/// on an output of `out_w` x `out_h` logical pixels. An unmapped layer has no geometry at all (the
/// caller passes nothing), and a zero-area or fully off-output layer does not paint over the window,
/// so neither may veto scanout. A hidden panel must not block a fullscreen game.
#[must_use]
pub fn layer_intersects_output(geometry: (i32, i32, i32, i32), out_w: i32, out_h: i32) -> bool {
    let (x, y, w, h) = geometry;
    w > 0 && h > 0 && out_w > 0 && out_h > 0 && x < out_w && y < out_h && x + w > 0 && y + h > 0
}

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
    fn only_visible_layer_geometry_intersects_the_output() {
        assert!(layer_intersects_output((0, 0, 1920, 32), 1920, 1080));
        assert!(
            !layer_intersects_output((0, 0, 0, 32), 1920, 1080),
            "zero width is hidden"
        );
        assert!(
            !layer_intersects_output((0, 1080, 1920, 32), 1920, 1080),
            "below the output"
        );
        assert!(
            !layer_intersects_output((-40, 0, 40, 32), 1920, 1080),
            "fully left of it"
        );
        assert!(
            layer_intersects_output((-10, 0, 40, 32), 1920, 1080),
            "partly on the output"
        );
    }

    #[test]
    fn hidden_panel_does_not_veto_a_fullscreen_game() {
        let hidden_panel = Overlays {
            top_layer_intersects: layer_intersects_output((0, 0, 0, 0), 1920, 1080),
            ..Overlays::default()
        };
        assert_eq!(veto_reason(hidden_panel), None);
    }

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
