//! Centring of a transient window over its `WM_TRANSIENT_FOR` parent, clamped to the work area.

use crate::classifier::WindowKind;
use crate::frame::coords::RootRect;

/// Kinds whose `WM_TRANSIENT_FOR` parent centres them. Dialogs classify as `Normal`; utility
/// transients (tool palettes, option panels) centre too instead of opening at the work-area corner.
pub(super) fn centres_over_parent(kind: WindowKind) -> bool {
    matches!(kind, WindowKind::Normal | WindowKind::Utility)
}

/// Frame of `w` x `h` centred over `parent`, kept inside `work`. A frame larger than the work
/// area anchors to its top-left edge so its controls stay reachable.
pub(super) fn centre_over_parent(parent: RootRect, w: i32, h: i32, work: RootRect) -> RootRect {
    let x = parent.x.saturating_add(parent.w.saturating_sub(w) / 2);
    let y = parent.y.saturating_add(parent.h.saturating_sub(h) / 2);
    let x = x.clamp(
        work.x,
        work.x.saturating_add(work.w.saturating_sub(w).max(0)),
    );
    let y = y.clamp(
        work.y,
        work.y.saturating_add(work.h.saturating_sub(h).max(0)),
    );
    RootRect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: RootRect = RootRect::new(0, 40, 1600, 860);

    #[test]
    fn dialog_is_centred_over_parent() {
        let parent = RootRect::new(400, 300, 400, 300);
        assert_eq!(
            centre_over_parent(parent, 200, 100, WORK),
            RootRect::new(500, 400, 200, 100)
        );
    }

    #[test]
    fn dialog_near_edge_is_clamped_into_work_area() {
        let parent = RootRect::new(0, 0, 100, 100);
        // Centred would be (-50, -25): clamped to the work-area origin.
        assert_eq!(
            centre_over_parent(parent, 200, 150, WORK),
            RootRect::new(0, 40, 200, 150)
        );
        let corner = RootRect::new(1500, 800, 100, 100);
        assert_eq!(
            centre_over_parent(corner, 300, 200, WORK),
            RootRect::new(1300, 700, 300, 200)
        );
    }

    #[test]
    fn splash_is_centred_on_work_area() {
        // Splash has no parent: its work area stands in as the parent (manage path: centre_splash).
        assert_eq!(
            centre_over_parent(WORK, 220, 130, WORK),
            RootRect::new(690, 40 + (860 - 130) / 2, 220, 130)
        );
    }

    #[test]
    fn normal_and_utility_transients_centre_over_parent() {
        assert!(centres_over_parent(WindowKind::Normal));
        assert!(centres_over_parent(WindowKind::Utility));
        assert!(!centres_over_parent(WindowKind::Popup));
        assert!(!centres_over_parent(WindowKind::Dock));
        assert!(!centres_over_parent(WindowKind::Desktop));
    }

    #[test]
    fn utility_transient_centres_on_parent_not_work_area_corner() {
        // A utility palette over a parent in the middle of the work area is centred, not at (0, 40).
        let parent = RootRect::new(600, 300, 400, 300);
        assert_eq!(
            centre_over_parent(parent, 180, 120, WORK),
            RootRect::new(710, 390, 180, 120)
        );
    }

    #[test]
    fn oversize_dialog_anchors_to_work_area_origin() {
        let parent = RootRect::new(100, 100, 50, 50);
        assert_eq!(
            centre_over_parent(parent, 2000, 1000, WORK),
            RootRect::new(0, 40, 2000, 1000)
        );
    }
}
