//! Cached managed-window hit classification for the pointer path.
//!
//! `WindowModel::hit` walks the visible stack top-down and rebuilds each frame rectangle before
//! classifying a point. A high-rate pointer stream moves through many sub-pixel positions that
//! classify identically, so the cache keeps the last answer together with the *region* of points
//! that provably classify the same way, and only rescans when the pointer leaves that region.
//!
//! The region is a half-open rectangle `[x0, x1) x [y0, y1)`. Every comparison `WindowModel::hit`
//! makes against a window's geometry is `px < t` or `px >= t` (likewise for `py`) for some
//! threshold `t` taken from that window's frame, client rect, grips, corners or titlebar buttons.
//! For a point `p`, the region narrows each axis to the nearest thresholds around `p`: thresholds
//! `<= p` raise the lower bound, thresholds `> p` lower the upper bound. Every point inside the
//! region then sits on the same side of every threshold `p` sat on, so every comparison, and the
//! answer, is unchanged. Only the windows the top-down walk actually examined (up to and including
//! the answering window) contribute thresholds; windows below the answer cannot change it.
//!
//! Validity is tied to a generation: `WindowModel::revision` is bumped by every canonical mutator,
//! so any stacking, geometry, workspace or decoration change drops the region. The O(1) witness
//! (model identity, window count, workspace and top stack entry) stays as a second guard. Surface
//! focus, popups, layers, input regions and constraints are still resolved by the live scene walk
//! on every event, so no focus, enter/leave, modal or relative-pointer semantics depend on this.

use std::cell::RefCell;

use smithay::utils::{Logical, Point};

use crate::model::{
    BUTTON_GAP, BUTTON_SIZE, Grips, Hit, Managed, Mode, RESIZE_EDGE_RB, RESIZE_OUTSIDE,
    TITLEBAR_HEIGHT, WindowId, WindowModel,
};

/// Identity of one model state. Two lookups with equal generations see the same stack and geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Generation {
    revision: u64,
    model: usize,
    len: usize,
    workspace: usize,
    top_id: WindowId,
    top_rect: (i32, i32, i32, i32),
    top_workspace: usize,
    top_minimized: bool,
    top_titlebars: bool,
    top_client_side: bool,
    top_mode: u8,
}

/// Half-open rectangle `[x0, x1) x [y0, y1)` of points that classify exactly like the point it was
/// built for. `Default` is the empty region, which contains nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct HitRegion {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
}

impl HitRegion {
    fn unbounded() -> Self {
        Self {
            x0: f64::NEG_INFINITY,
            x1: f64::INFINITY,
            y0: f64::NEG_INFINITY,
            y1: f64::INFINITY,
        }
    }

    /// Narrow the x axis around `at` by one threshold: the side `at` sits on decides which bound it
    /// tightens, so `at` itself always stays inside the region.
    fn narrow_x(&mut self, at: f64, threshold: f64) {
        if threshold <= at {
            self.x0 = self.x0.max(threshold);
        } else {
            self.x1 = self.x1.min(threshold);
        }
    }

    fn narrow_y(&mut self, at: f64, threshold: f64) {
        if threshold <= at {
            self.y0 = self.y0.max(threshold);
        } else {
            self.y1 = self.y1.min(threshold);
        }
    }

    /// True when `(x, y)` lies in the region. Bounds follow the half-open convention of `Rect`.
    pub(super) fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

/// Result of a hover-cache lookup: `Miss` needs a rescan, while `Cached` holds a proven answer
/// (which may itself be `None` for "no window hit").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HoverHit {
    Miss,
    Cached(Option<Hit>),
}

impl HoverHit {
    /// The proven answer, or `classify` on a miss.
    pub(crate) fn unwrap_or_else(self, classify: impl FnOnce() -> Option<Hit>) -> Option<Hit> {
        match self {
            Self::Miss => classify(),
            Self::Cached(hit) => hit,
        }
    }
}

/// One reusable classification and the region it is valid for.
#[derive(Default)]
pub(super) struct HitCache {
    generation: Option<Generation>,
    region: HitRegion,
    hit: Option<Hit>,
}

impl HitCache {
    /// Return the answer for `location`. The cached answer is reused while the model generation is
    /// unchanged and `location` stays inside the region proven for the last answer; otherwise
    /// `classify` runs once and the new answer gets a fresh region. A local cache lets tests count
    /// classifications without a compositor fixture; production uses the thread-local below.
    pub(super) fn resolve(
        &mut self,
        model: &WindowModel,
        location: Point<f64, Logical>,
        classify: impl FnOnce() -> Option<Hit>,
    ) -> Option<Hit> {
        let generation = generation_key(model);
        let (x, y) = (location.x, location.y);
        if self.generation == Some(generation) && self.region.contains(x, y) {
            return self.hit;
        }
        let hit = classify();
        self.generation = Some(generation);
        self.region = region_for(model, x, y, hit);
        self.hit = hit;
        hit
    }

    /// Read-only lookup: the cached answer when the generation matches and `location` lies in the
    /// proven region, otherwise a `HoverHit::Miss`. Never classifies and never mutates the cache.
    pub(super) fn peek(&self, model: &WindowModel, location: Point<f64, Logical>) -> HoverHit {
        let valid = self.generation == Some(generation_key(model))
            && self.region.contains(location.x, location.y);
        if valid {
            HoverHit::Cached(self.hit)
        } else {
            HoverHit::Miss
        }
    }

    /// Forget the answer: the next lookup must classify again.
    pub(super) fn forget(&mut self) {
        self.generation = None;
    }
}

thread_local! {
    static MANAGED_HIT: RefCell<HitCache> = RefCell::new(HitCache::default());
}

fn mode_key(mode: Mode) -> u8 {
    match mode {
        Mode::Normal => 0,
        Mode::Snapped(_) => 1,
        Mode::Maximized => 2,
        Mode::Fullscreen => 3,
    }
}

/// Generation of the model state, read in constant time; no window stack is walked.
pub(super) fn generation_key(model: &WindowModel) -> Generation {
    let top = model.managed().last();
    Generation {
        revision: model.revision(),
        model: std::ptr::from_ref(model) as usize,
        len: model.managed().len(),
        workspace: model.current_workspace(),
        top_id: top.map_or(0, |window| window.id),
        top_rect: top.map_or((0, 0, 0, 0), |window| {
            (window.rect.x, window.rect.y, window.rect.w, window.rect.h)
        }),
        top_workspace: top.map_or(0, |window| window.workspace),
        top_minimized: top.is_some_and(|window| window.minimized),
        top_titlebars: top.is_some_and(|window| window.titlebars),
        top_client_side: top.is_some_and(|window| window.client_side),
        top_mode: top.map_or(0, |window| mode_key(window.mode)),
    }
}

/// The region around `(px, py)` in which `hit` stays the answer. Mirrors the windows that
/// `WindowModel::hit` examines, in the same top-down order, and stops at the answering window.
fn region_for(model: &WindowModel, px: f64, py: f64, hit: Option<Hit>) -> HitRegion {
    let target = hit.map(|hit| match hit {
        Hit::Button(window, _)
        | Hit::Titlebar(window)
        | Hit::Resize(window)
        | Hit::Client(window) => window,
    });
    let mut region = HitRegion::unbounded();
    for window in model.managed().iter().rev() {
        if window.workspace != model.current_workspace() || window.minimized {
            continue;
        }
        let grips = model.grips_for_rect(window.rect);
        narrow_by_window(&mut region, window, grips, px, py);
        if Some(window.id) == target {
            break;
        }
    }
    region
}

/// Every threshold `WindowModel::hit` compares `window`'s geometry against, on both axes. A
/// superset is safe: extra thresholds only shrink the region. The grips, corners, reach, frame,
/// client rect and titlebar button rectangles are all covered.
fn narrow_by_window(region: &mut HitRegion, window: &Managed, grips: Grips, px: f64, py: f64) {
    let frame = window.frame();
    let rect = window.rect;
    let frame_right = frame.x + frame.w;
    let frame_bottom = frame.y + frame.h;
    let rect_right = rect.x + rect.w;
    let rect_bottom = rect.y + rect.h;

    for x in [
        // Handle reach and frame containment.
        frame.x,
        frame_right,
        frame_right + RESIZE_OUTSIDE,
        // Corner squares (left, right depth for a top and a bottom corner).
        frame.x + grips.corner,
        frame_right - grips.corner,
        frame_right - RESIZE_EDGE_RB,
        // Client rectangle and its grip bands.
        rect.x,
        rect_right,
        rect.x + grips.band,
        rect_right - RESIZE_EDGE_RB,
        // Frame-less outside resize ring.
        rect.x - grips.band,
        rect_right + grips.band,
    ] {
        region.narrow_x(px, f64::from(x));
    }
    // Titlebar buttons are right-aligned in `button_rect`, one slot apart.
    let slot = BUTTON_SIZE + BUTTON_GAP;
    let right = frame_right - BUTTON_GAP;
    for step in 1..=3 {
        let left = right - step * slot;
        region.narrow_x(px, f64::from(left));
        region.narrow_x(px, f64::from(left + BUTTON_SIZE));
    }

    for y in [
        frame.y,
        frame_bottom,
        frame_bottom + RESIZE_OUTSIDE,
        frame.y + grips.corner,
        frame.y + grips.band,
        frame_bottom - RESIZE_EDGE_RB,
        frame.y + TITLEBAR_HEIGHT,
        rect.y,
        rect_bottom,
        rect.y + grips.band,
        rect_bottom - RESIZE_EDGE_RB,
        // Frame-less outside resize ring.
        rect.y - grips.band,
        rect_bottom + grips.band,
    ] {
        region.narrow_y(py, f64::from(y));
    }
}

/// Classify `location`, reusing the last answer while the pointer stays in its proven region.
pub(super) fn cached_managed_hit(
    model: &WindowModel,
    location: Point<f64, Logical>,
) -> Option<Hit> {
    MANAGED_HIT.with(|cache| {
        cache
            .borrow_mut()
            .resolve(model, location, || model.hit(location.x, location.y))
    })
}

/// Hover lookup for the render path. `HoverHit::Miss` needs a rescan with `WindowModel::hit`; a
/// `Cached` answer equals that rescan, because the region is proven.
pub(crate) fn hover_managed_hit(model: &WindowModel, location: Point<f64, Logical>) -> HoverHit {
    MANAGED_HIT.with(|cache| {
        cache
            .try_borrow()
            .map_or(HoverHit::Miss, |cache| cache.peek(model, location))
    })
}

/// Drop the cached answer, e.g. after a lock-hint warp outside the motion path.
pub(super) fn invalidate_managed_hit() {
    MANAGED_HIT.with(|cache| cache.borrow_mut().forget());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Rect;
    use std::cell::Cell;

    const STEP: f64 = 0.25;

    fn two_windows() -> WindowModel {
        let mut model = WindowModel::new(1);
        model.configure(true, 0);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        model.add(2, Rect::new(100, 100, 600, 400), 0);
        model
    }

    /// Inclusive sweep from `from` to `to` in `step` increments.
    fn steps(from: f64, to: f64, step: f64) -> Vec<f64> {
        let count = ((to - from) / step).round() as u32;
        (0..=count).map(|i| from + step * f64::from(i)).collect()
    }

    fn at(cache: &mut HitCache, model: &WindowModel, x: f64, y: f64) -> Option<Hit> {
        cache.resolve(model, Point::<f64, Logical>::from((x, y)), || {
            model.hit(x, y)
        })
    }

    fn counted(
        cache: &mut HitCache,
        model: &WindowModel,
        x: f64,
        y: f64,
        calls: &Cell<usize>,
    ) -> Option<Hit> {
        cache.resolve(model, Point::<f64, Logical>::from((x, y)), || {
            calls.set(calls.get() + 1);
            model.hit(x, y)
        })
    }

    /// Every point of the sweep, in order, must match the uncached classifier.
    fn assert_sweep_matches(cache: &mut HitCache, model: &WindowModel, xs: &[f64], ys: &[f64]) {
        for &y in ys {
            for &x in xs {
                assert_eq!(
                    at(cache, model, x, y),
                    model.hit(x, y),
                    "cached hit diverged from the classifier at ({x}, {y})"
                );
            }
        }
    }

    /// Every probe inside the region of `(x, y)` must classify like `(x, y)`.
    fn assert_region_is_constant(model: &WindowModel, x: f64, y: f64) {
        let hit = model.hit(x, y);
        let region = region_for(model, x, y, hit);
        assert!(region.contains(x, y), "a region contains its own point");
        let xs = steps(region.x0.max(x - 24.0), region.x1.min(x + 24.0), 0.5);
        let ys = steps(region.y0.max(y - 24.0), region.y1.min(y + 24.0), 0.5);
        for &qy in &ys {
            for &qx in &xs {
                if region.contains(qx, qy) {
                    assert_eq!(
                        model.hit(qx, qy),
                        hit,
                        "({qx}, {qy}) is inside the region of ({x}, {y}) but classifies differently"
                    );
                }
            }
        }
    }

    #[test]
    fn peek_only_returns_answers_inside_the_current_region() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let point = Point::<f64, Logical>::from((400.0, 300.0));
        let inside = Point::<f64, Logical>::from((400.25, 300.0));
        let outside = Point::<f64, Logical>::from((690.0, 300.0));

        assert_eq!(cache.peek(&model, point), HoverHit::Miss);
        assert_eq!(
            at(&mut cache, &model, point.x, point.y),
            model.hit(point.x, point.y)
        );
        assert_eq!(
            cache.peek(&model, inside),
            HoverHit::Cached(model.hit(inside.x, inside.y))
        );
        assert_eq!(cache.peek(&model, outside), HoverHit::Miss);
        assert_eq!(
            at(&mut cache, &model, inside.x, inside.y),
            model.hit(inside.x, inside.y)
        );
        let before = model.revision();
        model.raise(1);
        assert_ne!(model.revision(), before);
        assert_eq!(cache.peek(&model, inside), HoverHit::Miss);
    }

    #[test]
    fn hover_lookup_handles_cached_empty_hits_and_borrow_conflicts() {
        let model = two_windows();
        let point = Point::<f64, Logical>::from((-100.0, -100.0));
        invalidate_managed_hit();
        assert_eq!(hover_managed_hit(&model, point), HoverHit::Miss);
        assert_eq!(
            cached_managed_hit(&model, point),
            model.hit(point.x, point.y)
        );
        assert_eq!(hover_managed_hit(&model, point), HoverHit::Cached(None));
        MANAGED_HIT.with(|cache| {
            let _borrow = cache.borrow_mut();
            assert_eq!(hover_managed_hit(&model, point), HoverHit::Miss);
        });
        invalidate_managed_hit();
    }

    #[test]
    fn raising_a_window_invalidates_the_cached_hit() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let point = (400.0, 300.0);
        let top = at(&mut cache, &model, point.0, point.1);
        assert_eq!(top, Some(Hit::Client(2)));
        assert_eq!(
            at(&mut cache, &model, point.0, point.1),
            top,
            "no-op motion reuses the hit"
        );

        let before = model.revision();
        model.raise(1);
        assert_ne!(
            model.revision(),
            before,
            "canonical raise bumps the revision"
        );
        let raised = at(&mut cache, &model, point.0, point.1);
        assert_eq!(
            raised,
            Some(Hit::Client(1)),
            "a raise changes the topmost owner"
        );
        assert_ne!(raised, top);
    }

    #[test]
    fn geometry_and_decoration_changes_invalidate_the_cached_hit() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let point = (400.0, 300.0);
        assert_eq!(
            at(&mut cache, &model, point.0, point.1),
            Some(Hit::Client(2))
        );

        let before = model.revision();
        model.set_rect(2, Rect::new(1000, 100, 600, 400));
        assert_ne!(
            model.revision(),
            before,
            "canonical geometry change bumps the revision"
        );
        assert_eq!(
            at(&mut cache, &model, point.0, point.1),
            Some(Hit::Client(1)),
            "moving the top window exposes the one below"
        );

        let band = (
            400.0,
            f64::from(model.get(1).unwrap().rect.y) - f64::from(TITLEBAR_HEIGHT) / 2.0,
        );
        assert!(
            matches!(
                at(&mut cache, &model, band.0, band.1),
                Some(Hit::Titlebar(1) | Hit::Resize(1) | Hit::Button(1, _))
            ),
            "the decoration is compositor-owned"
        );
        let before = model.revision();
        model.configure(false, 0);
        assert_ne!(
            model.revision(),
            before,
            "canonical decoration change bumps the revision"
        );
        assert_ne!(
            at(&mut cache, &model, band.0, band.1),
            Some(Hit::Titlebar(1)),
            "removing the band invalidates the old decoration hit"
        );
    }

    #[test]
    fn a_mutation_below_the_top_entry_invalidates_the_cached_hit() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let point = (50.0, 300.0);
        assert_eq!(
            at(&mut cache, &model, point.0, point.1),
            Some(Hit::Client(1))
        );

        // The top entry is unchanged, so only the bumped revision can reject the stale answer.
        let before = generation_key(&model);
        model.set_rect(1, Rect::new(1000, 100, 600, 400));
        let after = generation_key(&model);
        assert_eq!(before.top_id, after.top_id);
        assert_eq!(before.top_rect, after.top_rect);
        assert_ne!(
            before.revision, after.revision,
            "the mutator, not the witness, bumps"
        );
        assert_eq!(at(&mut cache, &model, point.0, point.1), None);
    }

    #[test]
    fn repeated_and_sub_pixel_motion_inside_a_region_classifies_once() {
        let model = two_windows();
        let mut cache = HitCache::default();
        let calls = Cell::new(0);
        for x in steps(300.0, 310.0, STEP) {
            assert_eq!(
                counted(&mut cache, &model, x, 300.0, &calls),
                model.hit(x, 300.0)
            );
        }
        assert_eq!(
            calls.get(),
            1,
            "motion inside one region does not rescan the stack"
        );
    }

    #[test]
    fn crossing_a_threshold_classifies_again() {
        let model = two_windows();
        let mut cache = HitCache::default();
        let calls = Cell::new(0);
        assert_eq!(
            counted(&mut cache, &model, 400.0, 300.0, &calls),
            Some(Hit::Client(2))
        );
        // Past the top window's right corner threshold (684): outside the first region, so the
        // point classifies again and gets its own region.
        let corner = (690.0, 300.0);
        assert_eq!(
            counted(&mut cache, &model, corner.0, corner.1, &calls),
            model.hit(corner.0, corner.1)
        );
        assert_eq!(
            calls.get(),
            2,
            "leaving the region classifies the new point"
        );
    }

    #[test]
    fn boundary_sweeps_match_the_uncached_classifier() {
        let xs: Vec<f64> = steps(90.0, 125.0, STEP)
            .into_iter()
            .chain(steps(675.0, 720.0, STEP))
            .collect();
        let ys: Vec<f64> = steps(40.0, 130.0, STEP)
            .into_iter()
            .chain(steps(480.0, 520.0, STEP))
            .collect();
        let mut model = two_windows();
        for titlebars in [true, false] {
            model.configure(titlebars, 0);
            let mut cache = HitCache::default();
            assert_sweep_matches(&mut cache, &model, &xs, &[150.0, 300.0, 460.0]);
            assert_sweep_matches(&mut cache, &model, &[120.0, 400.0, 690.0], &ys);
        }
    }

    #[test]
    fn regions_are_constant_at_and_around_every_boundary() {
        let model = two_windows();
        let points = vec![
            (400.0, 300.0),
            (112.0, 300.0),
            (111.75, 300.0),
            (100.0, 300.0),
            (116.0, 80.0),
            (684.0, 300.0),
            (683.75, 300.0),
            (698.0, 300.0),
            (700.0, 300.0),
            (705.5, 300.0),
            (690.0, 120.0),
            (695.0, 80.0),
            (400.0, 72.0),
            (400.0, 88.0),
            (400.0, 500.0),
            (300.0, 520.0),
            (50.0, 300.0),
        ];
        for (x, y) in points {
            assert_region_is_constant(&model, x, y);
        }
    }

    #[test]
    fn windows_below_the_answer_do_not_shrink_its_region() {
        let full = two_windows();
        let mut solo = two_windows();
        solo.remove(1);
        let (x, y) = (400.0, 300.0);
        assert_eq!(
            region_for(&full, x, y, full.hit(x, y)),
            region_for(&solo, x, y, solo.hit(x, y)),
            "the window beneath the top one contributes no threshold"
        );
    }

    #[test]
    fn restacking_keeps_reused_answers_correct() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let xs = steps(90.0, 125.0, STEP);
        assert_sweep_matches(&mut cache, &model, &xs, &[300.0]);
        assert_eq!(at(&mut cache, &model, 400.0, 300.0), Some(Hit::Client(2)));

        model.raise(1);
        assert_sweep_matches(&mut cache, &model, &xs, &[300.0]);
        assert_eq!(
            at(&mut cache, &model, 400.0, 300.0),
            Some(Hit::Client(1)),
            "the restacked window answers from its new region"
        );
        assert_region_is_constant(&model, 400.0, 300.0);
    }

    #[test]
    fn forget_forces_a_fresh_classification() {
        let model = two_windows();
        let mut cache = HitCache::default();
        let calls = Cell::new(0);
        assert!(counted(&mut cache, &model, 400.0, 300.0, &calls).is_some());
        cache.forget();
        assert!(counted(&mut cache, &model, 400.0, 300.0, &calls).is_some());
        assert_eq!(calls.get(), 2, "forget drops the answer and its region");
    }
}
