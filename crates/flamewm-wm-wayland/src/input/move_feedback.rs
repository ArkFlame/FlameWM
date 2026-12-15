//! What an interactive move shows: the live client rect (content mode only) and the ring drawn
//! around the landing rect. Pure, so the two `showContentWhileDragging` modes are unit-tested here.

use flamewm_render_core::outline::RingOverlay;

use crate::model::Rect;
use crate::snap_preview::{Piece, ring_pieces, stroke_damage};

/// Per-motion feedback for a move grab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MoveFeedback {
    /// Client rect the window is moved to now. `None` keeps the window in place (outline mode).
    pub live: Option<Rect>,
    /// Frame rect outlined by the selection-style ring. `None` hides the ring.
    pub ring: Option<Rect>,
}

/// Content mode moves the window live and outlines only a snap zone. Outline mode keeps the window
/// in place and outlines the snap zone when one is targeted, otherwise the free landing frame.
pub(super) fn move_feedback(
    show_content: bool,
    snap_zone: Option<Rect>,
    floating_client: Rect,
    floating_frame: Rect,
) -> MoveFeedback {
    let ring = match snap_zone {
        Some(zone) => Some(zone),
        None if show_content => None,
        None => Some(floating_frame),
    };
    MoveFeedback {
        live: show_content.then_some(floating_client),
        ring,
    }
}

/// Outline damage of a move motion: the stroke damage between the ring of `before` and the ring of
/// `after`, through the shared [`stroke_damage`]. `style` is the snap-preview ring (the accent), so
/// the pieces are the ones the preview draws. The live client rect is not outline and is ignored; a
/// content-mode move with no snap zone therefore damages nothing.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn ring_damage(
    style: RingOverlay,
    before: &MoveFeedback,
    after: &MoveFeedback,
) -> Vec<Piece> {
    stroke_damage(
        &ring_outline(style, before.ring),
        &ring_outline(style, after.ring),
    )
}

/// The root-space pieces of a ring frame, empty when no ring is drawn.
fn ring_outline(style: RingOverlay, ring: Option<Rect>) -> Vec<Piece> {
    ring.map_or_else(Vec::new, |r| ring_pieces(style, r.w, r.h, (r.x, r.y)))
}

/// Whether a move motion must rebuild the cached scene. The DRM path reuses the cached elements on
/// pointer-only paints, so a moved window or a ring change that the scene holds must rebuild it.
///
/// In fast mode (`fast`, the cursor-slice ring) a ring that only moves or resizes while it stays
/// visible is drawn by the cursor-only paint, so it does not rebuild. A ring that appears or
/// disappears (`ring_toggled`) does not rebuild either (the hide scrub covers it); a moved window
/// (content mode) does. The kill
/// switch keeps the ring in the scene, so any ring change rebuilds, as before.
pub(super) const fn needs_scene_rebuild(
    fast: bool,
    ring_changed: bool,
    ring_toggled: bool,
    rect_changed: bool,
) -> bool {
    if fast {
        // A ring that appears is drawn by the cursor paint; one that vanishes owes the single scrub
        // paint `SnapPreview::hide` queues. Rebuilding the scene here as well made every snap-zone
        // crossing cost two full builds.
        let _ = ring_toggled;
        rect_changed
    } else {
        ring_changed || rect_changed
    }
}

/// Rounded delta a move or resize grab applies from its origin to the current pointer sample.
/// Geometry only ever sees this integer step, so a high-rate burst collapses to its last sample
/// without changing the result.
pub(super) fn grab_delta(origin: (f64, f64), latest: (f64, f64)) -> (i32, i32) {
    (
        (latest.0 - origin.0).round() as i32,
        (latest.1 - origin.1).round() as i32,
    )
}

/// Whether a grab release owes a repaint. Hiding the ring changes the scene even when no geometry
/// committed; an outline-mode commit has never been drawn live and must be shown at release.
pub(super) const fn release_needs_paint(ring_hidden: bool, geometry_committed: bool) -> bool {
    ring_hidden || geometry_committed
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: Rect = Rect {
        x: 100,
        y: 130,
        w: 640,
        h: 400,
    };
    const FRAME: Rect = Rect {
        x: 100,
        y: 100,
        w: 640,
        h: 430,
    };
    const ZONE: Rect = Rect {
        x: 0,
        y: 0,
        w: 672,
        h: 637,
    };

    #[test]
    fn outline_mode_keeps_window_and_outlines_free_frame() {
        let fb = move_feedback(false, None, CLIENT, FRAME);
        assert_eq!(fb.live, None, "surface stays until release");
        assert_eq!(fb.ring, Some(FRAME));
    }

    #[test]
    fn outline_mode_outlines_snap_zone_when_targeted() {
        let fb = move_feedback(false, Some(ZONE), CLIENT, FRAME);
        assert_eq!(fb.live, None);
        assert_eq!(fb.ring, Some(ZONE));
    }

    #[test]
    fn content_mode_moves_live_and_outlines_only_snap_zone() {
        let free = move_feedback(true, None, CLIENT, FRAME);
        assert_eq!(free.live, Some(CLIENT));
        assert_eq!(free.ring, None, "no free-move outline in content mode");

        let snapped = move_feedback(true, Some(ZONE), CLIENT, FRAME);
        assert_eq!(snapped.live, Some(CLIENT));
        assert_eq!(snapped.ring, Some(ZONE));
    }

    /// Kill switch (`FLAMEWM_RESIZE_RING_FAST=0`): the ring lives in the scene, so any ring change
    /// or moved window rebuilds it.
    #[test]
    fn kill_switch_rebuilds_on_any_ring_or_rect_change() {
        assert!(needs_scene_rebuild(false, true, false, false));
        assert!(needs_scene_rebuild(false, false, false, true));
        assert!(needs_scene_rebuild(false, true, true, true));
        assert!(!needs_scene_rebuild(false, false, false, false));
    }

    /// Fast mode: a ring that moves while visible is a cursor-only paint. Appearing or vanishing
    /// rings are cursor paints too (the hide scrub clears them); content-mode window moves rebuild.
    #[test]
    fn fast_ring_changes_are_cursor_only_and_only_a_window_move_rebuilds() {
        assert!(!needs_scene_rebuild(true, true, false, false), "ring moved");
        assert!(!needs_scene_rebuild(true, false, false, false), "no change");
        assert!(
            !needs_scene_rebuild(true, true, true, false),
            "ring appeared: the cursor paint draws it"
        );
        assert!(
            !needs_scene_rebuild(true, true, true, false),
            "ring vanished: the hide scrub clears it"
        );
        assert!(needs_scene_rebuild(true, true, false, true), "window moved");
    }

    #[test]
    fn grab_delta_uses_the_latest_rounded_sample() {
        assert_eq!(grab_delta((100.0, 50.0), (112.4, 47.6)), (12, -2));
        assert_eq!(grab_delta((100.0, 50.0), (112.5, 47.5)), (13, -3));
        // Sub-pixel samples inside one frame round to the same geometry step.
        assert_eq!(
            grab_delta((100.0, 50.0), (110.1, 51.9)),
            grab_delta((100.0, 50.0), (110.4, 51.6))
        );
        assert_eq!(grab_delta((100.0, 50.0), (100.0, 50.0)), (0, 0));
    }

    #[test]
    fn release_repaints_for_hidden_ring_or_committed_geometry() {
        assert!(release_needs_paint(true, false));
        assert!(release_needs_paint(false, true));
        assert!(release_needs_paint(true, true));
        assert!(!release_needs_paint(false, false));
    }

    const SMALL: Rect = Rect {
        x: 0,
        y: 0,
        w: 30,
        h: 20,
    };

    fn covers(pieces: &[Piece], x: i32, y: i32) -> bool {
        pieces
            .iter()
            .any(|&(px, py, w, h)| x >= px && x < px + w && y >= py && y < py + h)
    }

    #[test]
    fn content_mode_live_move_without_snap_zone_damages_no_outline() {
        let style = crate::snap_preview::ring_style(0x003d_aee9);
        let before = move_feedback(true, None, CLIENT, FRAME);
        let after = move_feedback(
            true,
            None,
            Rect {
                x: CLIENT.x + 5,
                ..CLIENT
            },
            Rect {
                x: FRAME.x + 5,
                ..FRAME
            },
        );
        assert_eq!(
            ring_damage(style, &before, &after),
            [] as [(i32, i32, i32, i32); 0]
        );
        assert_eq!(
            ring_damage(style, &after, &after),
            [] as [(i32, i32, i32, i32); 0]
        );
    }

    #[test]
    fn outline_move_damage_is_the_exact_ring_symmetric_difference() {
        let style = crate::snap_preview::ring_style(0x003d_aee9);
        let moved = Rect {
            x: 3,
            y: 2,
            ..SMALL
        };
        let before = move_feedback(false, None, CLIENT, SMALL);
        let after = move_feedback(false, None, CLIENT, moved);
        let damage = ring_damage(style, &before, &after);
        let old = ring_outline(style, Some(SMALL));
        let new = ring_outline(style, Some(moved));
        assert_eq!(damage, stroke_damage(&old, &new), "one stroke_damage path");
        assert_ne!(damage, [] as [(i32, i32, i32, i32); 0]);
        for y in -5..40 {
            for x in -5..50 {
                assert_eq!(
                    covers(&damage, x, y),
                    covers(&old, x, y) != covers(&new, x, y),
                    "pixel {x},{y}"
                );
            }
        }
    }

    #[test]
    fn snap_zone_entry_exit_and_hide_damage_the_ring_pieces() {
        let style = crate::snap_preview::ring_style(0x003d_aee9);
        let zone = Rect {
            x: 0,
            y: 0,
            w: 40,
            h: 30,
        };
        let free = move_feedback(false, None, CLIENT, SMALL);
        let snapped = move_feedback(false, Some(zone), CLIENT, SMALL);
        let hidden = move_feedback(true, None, CLIENT, SMALL);

        let enter = ring_damage(style, &free, &snapped);
        assert_eq!(
            enter,
            stroke_damage(
                &ring_outline(style, Some(SMALL)),
                &ring_outline(style, Some(zone))
            )
        );
        let mut leave = ring_damage(style, &snapped, &free);
        let mut enter_sorted = enter.clone();
        leave.sort_unstable();
        enter_sorted.sort_unstable();
        assert_eq!(
            leave, enter_sorted,
            "leaving the zone damages the same pieces"
        );
        assert_eq!(
            ring_damage(style, &snapped, &hidden),
            ring_outline(style, Some(zone)),
            "a hide damages the whole old zone ring"
        );
        assert_eq!(
            ring_damage(style, &hidden, &snapped),
            ring_outline(style, Some(zone)),
            "a first show damages the whole new ring"
        );
    }
}
