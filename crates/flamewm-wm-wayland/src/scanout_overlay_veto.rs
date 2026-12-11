//! Pure direct-scanout veto for overlays (remaster G28, G31). `drm/mod.rs` `scanout_eligible` already
//! vetoes the switcher (`no_switcher_overlay`). Every other surface that is drawn above a fullscreen
//! window outside the plane it scans out, or that changes the pixels the buffer shows, must drop the
//! frame to composition. `KWin`'s equivalent is `Effect::blocksDirectScanout` (plugins/blur)
//! checked in scene/workspacescene.cpp, which vetoes scanout for any effect that paints over
//! the window.

use std::sync::OnceLock;

use crate::model::{FullscreenIntent, Mode, Rect};

/// Opt-in gate for admitting a borderless cover as a scanout candidate. Default OFF.
/// Set `FLAMEWM_SCANOUT_BORDERLESS_COVER=1` (or `true`/`yes`/`on`) to enable.
#[must_use]
#[allow(dead_code)] // Only the drm-gated scene gate calls this; non-drm builds would warn.
pub fn borderless_cover_opt_in() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        flag_enabled(
            std::env::var("FLAMEWM_SCANOUT_BORDERLESS_COVER")
                .ok()
                .as_deref(),
        )
    })
}

/// Opt-in gate for letting a shell panel on the Top layer skip the scanout veto while a true
/// fullscreen window is the candidate. Default OFF. Set `FLAMEWM_SCANOUT_IGNORE_PANEL=1` to enable.
#[must_use]
pub fn ignore_panel_opt_in() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        flag_enabled(
            std::env::var("FLAMEWM_SCANOUT_IGNORE_PANEL")
                .ok()
                .as_deref(),
        )
    })
}

/// Opt-in gate for requesting overlay-plane scanout on a panel-only fullscreen frame. Default OFF.
/// Set `FLAMEWM_OVERLAY_SCANOUT=1` to enable. `TEST_ONLY`: the KMS acceptance is not verified yet.
#[must_use]
pub fn overlay_scanout_opt_in() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| flag_enabled(std::env::var("FLAMEWM_OVERLAY_SCANOUT").ok().as_deref()))
}

/// Whether the frame may request overlay-plane scanout. Every gate must hold: the env opt-in, the
/// `FLAMEWM_SCANOUT_IGNORE_PANEL` opt-in, a visible shell panel on the Top tier (`top_panel_visible`),
/// and no other veto reason (`other_veto` is the first reason from non-panel overlays, `None` when
/// the only overlay on the output is that panel). Pure so the decision is tested without a seat.
#[must_use]
pub fn overlay_plane_requested(
    opt_in: bool,
    ignore_panel: bool,
    top_panel_visible: bool,
    other_veto: Option<&str>,
) -> bool {
    opt_in && ignore_panel && top_panel_visible && other_veto.is_none()
}

fn flag_enabled(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

/// Whether the window on the output is a scanout candidate.
///
/// A requested fullscreen is always a candidate (unchanged default). A borderless cover is a
/// candidate only when the opt-in is on, it is the topmost managed owner (`!occluded`), no
/// move or resize grab is active, and its rect equals the output rect exactly. A movable or
/// resizable borderless window that does not fill the output therefore never gets the
/// fullscreen-only treatment.
#[must_use]
#[allow(dead_code)] // Only the drm-gated scene gate calls this; non-drm builds would warn.
pub fn scanout_candidate(
    borderless_cover_enabled: bool,
    mode: Mode,
    intent: FullscreenIntent,
    rect: Rect,
    output: Rect,
    occluded: bool,
    interactive_grab: bool,
) -> bool {
    match intent {
        FullscreenIntent::Requested => mode == Mode::Fullscreen,
        // The model stores a borderless cover as `Mode::Normal` with detached placement and
        // `FullscreenIntent::Borderless` (model.rs `set_fullscreen_on`), never as `Mode::Fullscreen`.
        FullscreenIntent::Borderless => {
            mode == Mode::Normal
                && borderless_cover_enabled
                && !occluded
                && !interactive_grab
                && rect == output
        }
    }
}

/// Layer-shell namespace the shell panel surface is expected to use. No client in this repo sets
/// it yet (the panel is a `.rwr` artifact, not a layer client), so the exemption is inert until a
/// panel surface is created with this namespace. Unverified against a running shell.
pub const SHELL_PANEL_NAMESPACE: &str = "flamewm-panel";

/// Whether a layer-shell surface with this namespace is the shell panel.
#[must_use]
pub fn is_shell_panel(namespace: &str) -> bool {
    namespace == SHELL_PANEL_NAMESPACE
}

/// Which layer-shell tier a visible surface sits on, for the panel exemption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerTier {
    Top,
    Overlay,
}

/// Whether a visible layer surface must NOT veto scanout. Only a shell panel on the Top tier is
/// exempt, and only while the candidate is a true (requested) fullscreen window: the panel is then
/// hidden or covered anyway. Overlay-tier surfaces, lock surfaces and every other surface keep
/// vetoing. Called from `drm/mod.rs` `scanout_candidate` behind `FLAMEWM_SCANOUT_IGNORE_PANEL`.
#[must_use]
pub fn panel_ignored_for_scanout(
    ignore_panel_enabled: bool,
    tier: LayerTier,
    is_shell_panel: bool,
    candidate_true_fullscreen: bool,
) -> bool {
    ignore_panel_enabled && tier == LayerTier::Top && is_shell_panel && candidate_true_fullscreen
}

/// Whether a mapped layer-shell surface, given as its output-local geometry `(x, y, w, h)`, is visible
/// on an output of `out_w` x `out_h` logical pixels. An unmapped layer has no geometry at all (the
/// caller passes nothing), and a zero-area or fully off-output layer does not paint over the window,
/// so neither may veto scanout. A hidden panel must not block a fullscreen game.
#[must_use]
pub fn layer_intersects_output(geometry: (i32, i32, i32, i32), out_w: i32, out_h: i32) -> bool {
    let (x, y, w, h) = geometry;
    w > 0
        && h > 0
        && out_w > 0
        && out_h > 0
        && x < out_w
        && y < out_h
        && i64::from(x) + i64::from(w) > 0
        && i64::from(y) + i64::from(h) > 0
}

/// Whether the Alt+Tab card, given as `(x, y, w, h)`, paints over a scanned-out surface of the same
/// shape. The shell centres the card on the fullscreen window's output, so for a game on that output
/// the card lands inside the game rect and the veto must hold. `card == None` means the WM does not
/// know where the card is, and that is treated as overlapping: an unknown card always vetoes.
#[must_use]
pub fn switcher_card_overlaps(
    card: Option<(i32, i32, i32, i32)>,
    surface: (i32, i32, i32, i32),
) -> bool {
    let Some((cx, cy, cw, ch)) = card else {
        return true;
    };
    let (sx, sy, sw, sh) = surface;
    cw > 0
        && ch > 0
        && sw > 0
        && sh > 0
        && i64::from(cx) < i64::from(sx) + i64::from(sw)
        && i64::from(cy) < i64::from(sy) + i64::from(sh)
        && i64::from(cx) + i64::from(cw) > i64::from(sx)
        && i64::from(cy) + i64::from(ch) > i64::from(sy)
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
    fn overlap_geometry_does_not_overflow() {
        assert!(layer_intersects_output(
            (1, 1, i32::MAX, i32::MAX),
            1920,
            1080
        ));
        assert!(switcher_card_overlaps(
            Some((i32::MAX - 1, 0, 10, 10)),
            (i32::MAX - 2, 0, 10, 10)
        ));
    }

    #[test]
    fn hidden_panel_does_not_veto_a_fullscreen_game() {
        let hidden_panel = Overlays {
            top_layer_intersects: layer_intersects_output((0, 0, 0, 0), 1920, 1080),
            ..Overlays::default()
        };
        assert_eq!(veto_reason(hidden_panel), None);
    }

    const OUT: Rect = Rect::new(0, 0, 1920, 1080);

    #[test]
    fn requested_fullscreen_is_always_a_candidate() {
        for enabled in [false, true] {
            assert!(scanout_candidate(
                enabled,
                Mode::Fullscreen,
                FullscreenIntent::Requested,
                OUT,
                OUT,
                false,
                false,
            ));
        }
    }

    #[test]
    fn borderless_cover_needs_the_opt_in_and_an_exact_output_rect() {
        let call = |enabled, rect, occluded, grab| {
            scanout_candidate(
                enabled,
                Mode::Normal,
                FullscreenIntent::Borderless,
                rect,
                OUT,
                occluded,
                grab,
            )
        };
        // Default OFF: a borderless cover is never a candidate.
        assert!(!call(false, OUT, false, false));
        // Opt-in, exact output rect, topmost, no grab: candidate.
        assert!(call(true, OUT, false, false));
        // Movable or resizable borderless window that does not fill the output: not a candidate.
        assert!(!call(true, Rect::new(100, 100, 1280, 720), false, false));
        // One pixel short of the output: not a candidate.
        assert!(!call(true, Rect::new(0, 0, 1919, 1080), false, false));
        // Covered by a window above it: not topmost, not a candidate.
        assert!(!call(true, OUT, true, false));
        // A move or resize grab is active: not a candidate.
        assert!(!call(true, OUT, false, true));
    }

    #[test]
    fn non_fullscreen_mode_is_never_a_candidate() {
        assert!(!scanout_candidate(
            true,
            Mode::Maximized,
            FullscreenIntent::Borderless,
            OUT,
            OUT,
            false,
            false,
        ));
    }

    #[test]
    fn only_a_top_layer_panel_over_a_true_fullscreen_is_ignored() {
        // Panel on Top, shell panel, true fullscreen candidate, opt-in on: ignored.
        assert!(panel_ignored_for_scanout(true, LayerTier::Top, true, true));
        // Opt-in off: keeps vetoing.
        assert!(!panel_ignored_for_scanout(
            false,
            LayerTier::Top,
            true,
            true
        ));
        // Overlay tier keeps vetoing.
        assert!(!panel_ignored_for_scanout(
            true,
            LayerTier::Overlay,
            true,
            true
        ));
        // Not the shell panel (any other Top surface) keeps vetoing.
        assert!(!panel_ignored_for_scanout(
            true,
            LayerTier::Top,
            false,
            true
        ));
        // Candidate is not a true fullscreen (borderless cover): keeps vetoing.
        assert!(!panel_ignored_for_scanout(
            true,
            LayerTier::Top,
            true,
            false
        ));
    }

    #[test]
    fn overlay_request_needs_every_gate_and_only_a_top_panel() {
        // All gates hold, the only overlay is the Top-tier panel: requested.
        assert!(overlay_plane_requested(true, true, true, None));
        // Env opt-in off: never requested, whatever else holds.
        assert!(!overlay_plane_requested(false, true, true, None));
        // Panel ignore opt-in off: the panel still vetoes, so no overlay request.
        assert!(!overlay_plane_requested(true, false, true, None));
        // No visible shell panel on Top: nothing to move onto the overlay plane.
        assert!(!overlay_plane_requested(true, true, false, None));
        // Any other veto (lock cover, non-panel Top layer, switcher) keeps the frame composited.
        assert!(!overlay_plane_requested(
            true,
            true,
            true,
            Some("lock_cover")
        ));
        assert!(!overlay_plane_requested(
            true,
            true,
            true,
            Some("top_layer_overlay")
        ));
        assert!(!overlay_plane_requested(
            true,
            true,
            true,
            Some("switcher_overlay")
        ));
    }

    #[test]
    fn opt_in_flags_accept_only_explicit_truthy_values() {
        assert!(flag_enabled(Some("1")));
        assert!(flag_enabled(Some(" TRUE ")));
        assert!(flag_enabled(Some("on")));
        assert!(!flag_enabled(Some("0")));
        assert!(!flag_enabled(Some("")));
        assert!(!flag_enabled(None));
    }

    #[test]
    fn switcher_card_only_vetoes_where_it_overlaps_the_surface() {
        let output = (0, 0, 1920, 1080);
        // Centred 420x300 card on the game's output: overlaps, so the veto holds.
        assert!(switcher_card_overlaps(Some((750, 390, 420, 300)), output));
        // Card on a second output to the right of the game surface: no overlap, no veto needed.
        assert!(!switcher_card_overlaps(Some((1920, 390, 420, 300)), output));
        // Zero-area card paints nothing.
        assert!(!switcher_card_overlaps(Some((750, 390, 0, 300)), output));
        // Unknown card geometry is treated as overlapping (safe default).
        assert!(switcher_card_overlaps(None, output));
    }

    #[test]
    fn unknown_card_bound_always_vetoes_scanout() {
        let game = (0, 0, 1920, 1080);
        assert!(switcher_card_overlaps(None, game));
        assert!(switcher_card_overlaps(None, (1920, 0, 1920, 1080)));
    }

    #[test]
    fn card_on_another_output_does_not_veto_the_game() {
        // Game on the left output; the card sits fully on the right output at x = 2790.
        let game = (0, 0, 1920, 1080);
        assert!(!switcher_card_overlaps(Some((2790, 390, 420, 300)), game));
    }

    #[test]
    fn card_touching_the_surface_edge_does_not_veto() {
        let game = (0, 0, 1920, 1080);
        // Right edge of the card meets the left edge of the game: zero-area overlap.
        assert!(!switcher_card_overlaps(Some((-420, 390, 420, 300)), game));
        // Bottom edge of the card meets the top edge of the game.
        assert!(!switcher_card_overlaps(Some((750, -300, 420, 300)), game));
        // One pixel of real overlap on the left edge must veto.
        assert!(switcher_card_overlaps(Some((-419, 390, 420, 300)), game));
    }

    #[test]
    fn same_output_overlap_vetoes_scanout() {
        let game = (1920, 0, 1920, 1080);
        assert!(switcher_card_overlaps(Some((2790, 390, 420, 300)), game));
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
