//! Occlusion for frame callbacks. A window whose frame lies entirely inside one window stacked above
//! it cannot be seen, so its client should not render a frame per refresh for nothing.
//!
//! The test is deliberately conservative: a single covering rectangle, never a union, so two windows
//! that together hide a third are not counted. An opaque-or-not answer is not needed because the
//! callers throttle covered windows instead of stopping them; a translucent cover only delays a
//! frame, it never freezes a window.
use super::{Rect, WindowId};
use std::cell::RefCell;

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
///
/// Front to back, one pass: a window is covered when some window above it covers it. A covered
/// window is never kept as a cover for the windows below it. That is exact, not a heuristic: if
/// `X` lies in covered `Y` and `Y` lies in `Z` above, then `X` lies in `Z` too, and the chain ends
/// at an uncovered window, so the uncovered covers alone decide every window. Empty rectangles
/// cover nothing, so they are not kept either. The cost is `n * u` for `n` windows and `u`
/// uncovered windows, which is linear for a stack that is mostly covered and never worse than the
/// old all-pairs scan.
///
/// Allocation-free in steady state: `covers_seen` is scratch and `out` receives the ids. Both are
/// cleared first and keep their capacity, so a caller that reuses them per frame allocates nothing.
pub fn occluded_into(
    top_first: &[(WindowId, Rect)],
    covers_seen: &mut Vec<Rect>,
    out: &mut Vec<WindowId>,
) {
    covers_seen.clear();
    out.clear();
    covers_seen.reserve(top_first.len());
    for &(id, rect) in top_first {
        if covers_seen.iter().any(|outer| covers(*outer, rect)) {
            out.push(id);
        } else if rect.w > 0 && rect.h > 0 {
            covers_seen.push(rect);
        }
    }
}

/// Allocating convenience over [`occluded_into`], kept for tests and as the reference result.
#[cfg(test)]
#[must_use]
pub fn occluded(top_first: &[(WindowId, Rect)]) -> Vec<WindowId> {
    let mut covers_seen = Vec::new();
    let mut out = Vec::new();
    occluded_into(top_first, &mut covers_seen, &mut out);
    out
}

#[derive(Default)]
struct Scratch {
    covers_seen: Vec<Rect>,
    covered_ids: Vec<WindowId>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

/// Runs `f` on the covered ids of `top_first`, using this thread's reusable buffers.
///
/// The buffers are taken out of the thread-local cell for the duration of `f`, so a nested call on
/// the same thread finds an empty default and never double-borrows. The buffers are put back after
/// `f` returns. If `f` panics they are simply dropped and rebuilt on the next call.
pub fn with_occluded<R>(top_first: &[(WindowId, Rect)], f: impl FnOnce(&[WindowId]) -> R) -> R {
    let mut scratch = SCRATCH.with(std::cell::RefCell::take);
    occluded_into(
        top_first,
        &mut scratch.covers_seen,
        &mut scratch.covered_ids,
    );
    let result = f(&scratch.covered_ids);
    SCRATCH.with(|cell| {
        cell.replace(scratch);
    });
    result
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
        assert_eq!(occluded(&[(2, BIG), (1, poking)]), Vec::<WindowId>::new());
    }

    #[test]
    fn stacking_order_matters_the_topmost_is_never_covered() {
        // The small window is on top, so it covers nothing; the big one is not inside it.
        let small = Rect::new(100, 100, 200, 200);
        assert_eq!(occluded(&[(1, small), (2, BIG)]), Vec::<WindowId>::new());
    }

    #[test]
    fn two_windows_that_only_together_cover_are_not_counted() {
        // The left and right halves together hide the middle, but neither alone covers it.
        let left = Rect::new(0, 0, 500, 800);
        let right = Rect::new(500, 0, 500, 800);
        let middle = Rect::new(400, 100, 200, 200);
        assert_eq!(
            occluded(&[(1, left), (2, right), (3, middle)]),
            Vec::<WindowId>::new()
        );
    }

    #[test]
    fn empty_rectangles_are_never_covered() {
        assert!(!covers(BIG, Rect::new(10, 10, 0, 0)));
    }

    /// The original all-pairs algorithm, kept verbatim as the oracle for the incremental version.
    fn occluded_all_pairs(top_first: &[(WindowId, Rect)]) -> Vec<WindowId> {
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

    /// Small deterministic LCG so the randomized comparison needs no dependency and is reproducible.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self, bound: i32) -> i32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            i32::try_from((self.0 >> 33) % u64::try_from(bound).unwrap()).unwrap()
        }
    }

    #[test]
    fn a_chain_of_covers_is_decided_by_the_uncovered_top() {
        // big > mid > small: mid is covered by big, small is covered by mid and by big. Skipping
        // mid as a cover must not change small's answer.
        let mid = Rect::new(100, 100, 400, 400);
        let small = Rect::new(150, 150, 50, 50);
        let order = [(1, BIG), (2, mid), (3, small)];
        assert_eq!(occluded(&order), vec![2, 3]);
        assert_eq!(occluded(&order), occluded_all_pairs(&order));
    }

    #[test]
    fn incremental_matches_all_pairs_on_random_stacks() {
        // Coordinates in a small space so covers happen often, with empty and touching rects too.
        let mut rng = Lcg(0x5eed_f1a3);
        for _case in 0..3000 {
            let n = rng.next(24) as usize;
            let order: Vec<(WindowId, Rect)> = (0..n)
                .map(|index| {
                    let x = rng.next(60);
                    let y = rng.next(60);
                    let w = rng.next(40);
                    let h = rng.next(40);
                    (index as WindowId, Rect::new(x, y, w, h))
                })
                .collect();
            assert_eq!(
                occluded(&order),
                occluded_all_pairs(&order),
                "stack {order:?}"
            );
        }
    }

    #[test]
    fn empty_covers_do_not_hide_later_windows() {
        // A zero-area window above must not cover anything, and the window under it stays visible.
        let order = [(1, Rect::new(0, 0, 0, 0)), (2, Rect::new(0, 0, 10, 10))];
        assert_eq!(occluded(&order), Vec::<WindowId>::new());
        assert_eq!(occluded(&order), occluded_all_pairs(&order));
    }
}
