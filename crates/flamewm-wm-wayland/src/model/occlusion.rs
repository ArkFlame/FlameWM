//! Occlusion for frame callbacks. A window whose frame lies entirely inside one window stacked above
//! it cannot be seen, so its client should not render a frame per refresh for nothing.
//!
//! The test is deliberately conservative: a single covering rectangle, never a union, so two windows
//! that together hide a third are not counted. An opaque-or-not answer is not needed because the
//! callers throttle covered windows instead of stopping them; a translucent cover only delays a
//! frame, it never freezes a window.
use super::{Rect, WindowId};

/// True when `inner` lies entirely within `outer`. Empty rectangles are never covered.
#[must_use]
pub fn covers(outer: Rect, inner: Rect) -> bool {
    inner.w > 0
        && inner.h > 0
        && inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

/// The windows in `top_first` (topmost first, visible only) that lie inside one window above them.
#[must_use]
pub fn occluded(top_first: &[(WindowId, Rect)]) -> Vec<WindowId> {
    top_first
        .iter()
        .enumerate()
        .filter(|(index, (_, rect))| {
            top_first[..*index]
                .iter()
                .any(|(_, above)| covers(*above, *rect))
        })
        .map(|(_, (id, _))| *id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIG: Rect = Rect::new(0, 0, 1000, 800);

    #[test]
    fn a_window_inside_one_above_it_is_covered() {
        let small = Rect::new(100, 100, 200, 200);
        assert!(covers(BIG, small));
        assert_eq!(occluded(&[(2, BIG), (1, small)]), vec![1]);
    }

    #[test]
    fn a_window_poking_out_is_not_covered() {
        let poking = Rect::new(900, 100, 200, 200);
        assert!(!covers(BIG, poking));
        assert!(occluded(&[(2, BIG), (1, poking)]).is_empty());
    }

    #[test]
    fn stacking_order_matters_the_topmost_is_never_covered() {
        // The small window is on top, so it covers nothing; the big one is not inside it.
        let small = Rect::new(100, 100, 200, 200);
        assert!(occluded(&[(1, small), (2, BIG)]).is_empty());
    }

    #[test]
    fn two_windows_that_only_together_cover_are_not_counted() {
        // The left and right halves together hide the middle, but neither alone covers it.
        let left = Rect::new(0, 0, 500, 800);
        let right = Rect::new(500, 0, 500, 800);
        let middle = Rect::new(400, 100, 200, 200);
        assert!(occluded(&[(1, left), (2, right), (3, middle)]).is_empty());
    }

    #[test]
    fn empty_rectangles_are_never_covered() {
        assert!(!covers(BIG, Rect::new(10, 10, 0, 0)));
    }
}
