//! Cached managed-window hit classification for the pointer path.
//!
//! `WindowModel::hit` walks the visible stack top-down and rebuilds each frame rectangle before
//! classifying a point. A high-rate pointer stream repeats the same point many times between
//! stacking and geometry changes, so the classification is cached against a mutation-bumped
//! revision and an O(1) witness (model identity, window count, workspace and top stack entry).
//! The old per-event hash of all nine fields of every managed window is gone.
//!
//! `WindowModel::revision` is bumped by every canonical mutator, so the cache is invalidated
//! regardless of which caller changed stacking, geometry, workspace or decorations. Surface focus,
//! popups, layers, input regions and constraints are still resolved by the live scene walk on every
//! event, so no focus, enter/leave, modal or relative-pointer semantics depend on this cache.

use std::cell::RefCell;

use smithay::utils::{Logical, Point};

use crate::model::{Hit, Mode, WindowId, WindowModel};

/// Identity of one cached classification: a revision plus an O(1) witness and the point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HitKey {
    generation: u64,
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
    x_bits: u64,
    y_bits: u64,
}

/// One reusable classification. `None` key means unknown, never "the hit is `None`".
#[derive(Default)]
pub(super) struct HitCache {
    key: Option<HitKey>,
    hit: Option<Hit>,
}

impl HitCache {
    /// Return the cached hit for `key`, computing it at most once per key. A local cache lets tests
    /// count classifications without a compositor fixture; production uses the thread-local below.
    pub(super) fn resolve(
        &mut self,
        key: HitKey,
        compute: impl FnOnce() -> Option<Hit>,
    ) -> Option<Hit> {
        if self.key == Some(key) {
            return self.hit;
        }
        let hit = compute();
        self.key = Some(key);
        self.hit = hit;
        hit
    }

    /// Forget the answer: the next lookup must classify again.
    pub(super) fn forget(&mut self) {
        self.key = None;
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

/// Key for one point against one model state. Every component is read in constant time; no window
/// stack is walked to build the key. Bit patterns keep sub-pixel motion distinct.
pub(super) fn hit_key(model: &WindowModel, location: Point<f64, Logical>) -> HitKey {
    let top = model.managed().last();
    HitKey {
        generation: model.revision(),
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
        x_bits: location.x.to_bits(),
        y_bits: location.y.to_bits(),
    }
}

/// Classify `location`, reusing the last answer when neither the point nor the model changed.
pub(super) fn cached_managed_hit(
    model: &WindowModel,
    location: Point<f64, Logical>,
) -> Option<Hit> {
    let key = hit_key(model, location);
    MANAGED_HIT.with(|cache| {
        cache
            .borrow_mut()
            .resolve(key, || model.hit(location.x, location.y))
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

    fn two_windows() -> WindowModel {
        let mut model = WindowModel::new(1);
        model.configure(true, 0);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        model.add(2, Rect::new(100, 100, 600, 400), 0);
        model
    }

    fn cached(cache: &mut HitCache, model: &WindowModel, point: (f64, f64)) -> Option<Hit> {
        let location = Point::<f64, Logical>::from(point);
        let key = hit_key(model, location);
        cache.resolve(key, || model.hit(location.x, location.y))
    }

    #[test]
    fn raising_a_window_invalidates_the_cached_hit() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let point = (400.0, 300.0);
        let top = cached(&mut cache, &model, point);
        assert_eq!(top, Some(Hit::Client(2)));
        assert_eq!(
            cached(&mut cache, &model, point),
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
        let raised = cached(&mut cache, &model, point);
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
        assert_eq!(cached(&mut cache, &model, point), Some(Hit::Client(2)));

        let before = model.revision();
        model.set_rect(2, Rect::new(1000, 100, 600, 400));
        assert_ne!(
            model.revision(),
            before,
            "canonical geometry change bumps the revision"
        );
        assert_eq!(
            cached(&mut cache, &model, point),
            Some(Hit::Client(1)),
            "moving the top window exposes the one below"
        );

        let band = (
            400.0,
            f64::from(model.get(1).unwrap().rect.y)
                - f64::from(crate::model::TITLEBAR_HEIGHT) / 2.0,
        );
        assert!(
            matches!(
                cached(&mut cache, &model, band),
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
            cached(&mut cache, &model, band),
            Some(Hit::Titlebar(1)),
            "removing the band invalidates the old decoration hit"
        );
    }

    #[test]
    fn a_mutation_below_the_top_entry_invalidates_the_cached_hit() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let point = (50.0, 300.0);
        assert_eq!(cached(&mut cache, &model, point), Some(Hit::Client(1)));

        // The top entry is unchanged, so only the bumped revision can reject the stale hit.
        let before = hit_key(&model, Point::from(point));
        model.set_rect(1, Rect::new(1000, 100, 600, 400));
        let after = hit_key(&model, Point::from(point));
        assert_eq!(before.top_id, after.top_id);
        assert_eq!(before.top_rect, after.top_rect);
        assert_ne!(
            before.generation, after.generation,
            "the canonical mutator, not the witness, hides a lower-window change"
        );
        assert_eq!(cached(&mut cache, &model, point), None);
    }

    #[test]
    fn no_op_motion_classifies_once_but_a_move_classifies_again() {
        let model = two_windows();
        let mut cache = HitCache::default();
        let calls = Cell::new(0);
        let classify = || {
            calls.set(calls.get() + 1);
            model.hit(400.0, 300.0)
        };
        let point = Point::<f64, Logical>::from((400.0, 300.0));
        let key = hit_key(&model, point);
        assert_eq!(cache.resolve(key, &classify), Some(Hit::Client(2)));
        assert_eq!(cache.resolve(key, &classify), Some(Hit::Client(2)));
        assert_eq!(calls.get(), 1, "a repeated point does not rescan the stack");

        let moved = Point::<f64, Logical>::from((401.0, 300.0));
        let moved_key = hit_key(&model, moved);
        assert_ne!(moved_key, key);
        assert!(cache.resolve(moved_key, &classify).is_some());
        assert_eq!(calls.get(), 2, "a real move classifies the new point");
    }

    #[test]
    fn canonical_mutators_invalidate_without_motion() {
        let mut model = two_windows();
        let mut cache = HitCache::default();
        let point = (400.0, 300.0);
        assert_eq!(cached(&mut cache, &model, point), Some(Hit::Client(2)));

        let band = (
            point.0,
            f64::from(model.get(2).unwrap().rect.y)
                - f64::from(crate::model::TITLEBAR_HEIGHT) / 2.0,
        );
        let before = model.revision();
        model.set_client_side(2, true);
        assert_ne!(model.revision(), before, "decoration negotiation bumps");
        assert!(
            !matches!(cached(&mut cache, &model, band), Some(Hit::Titlebar(2))),
            "the compositor band is gone after client-side decoration"
        );

        let before = model.revision();
        model.minimize(2);
        assert_ne!(model.revision(), before, "unmap bumps");
        assert_eq!(cached(&mut cache, &model, point), Some(Hit::Client(1)));

        let before = model.revision();
        model.restore(2);
        assert_ne!(model.revision(), before, "map bumps");
        let before = model.revision();
        model.remove(2);
        assert_ne!(model.revision(), before, "destroy bumps");
        assert_eq!(cached(&mut cache, &model, point), Some(Hit::Client(1)));
    }

    #[test]
    fn workspace_and_repeat_mutators_follow_the_revision_rule() {
        let mut model = WindowModel::new(2);
        model.add(1, Rect::new(0, 100, 600, 400), 0);
        let before = model.revision();
        assert!(model.switch_workspace(1));
        assert_ne!(model.revision(), before, "workspace change bumps");
        let before = model.revision();
        assert!(!model.switch_workspace(1), "repeat is a no-op");
        assert_eq!(model.revision(), before);
        model.set_rect(1, Rect::new(0, 100, 600, 400));
        assert_eq!(model.revision(), before, "an unchanged rect is a no-op");
        model.raise(1);
        assert_eq!(
            model.revision(),
            before,
            "raising the top window is a no-op"
        );
    }

    #[test]
    fn forget_forces_a_fresh_classification() {
        let model = two_windows();
        let mut cache = HitCache::default();
        let key = hit_key(&model, Point::from((400.0, 300.0)));
        assert!(cache.resolve(key, || model.hit(400.0, 300.0)).is_some());
        cache.forget();
        assert!(cache.resolve(key, || model.hit(400.0, 300.0)).is_some());
    }
}
