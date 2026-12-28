use super::SurfaceWindowLookup::{Hit, Miss};
use super::{CachedSurfaceWindow, SURFACE_WINDOW_CACHE_MAX, SurfaceWindowCache};

fn entry(
    window: Option<u64>,
    revision: u64,
    count: usize,
    pending: usize,
) -> CachedSurfaceWindow {
    CachedSurfaceWindow {
        window,
        model_revision: revision,
        managed_count: count,
        pending_associations: pending,
    }
}

#[test]
fn map_populates_and_unmap_changes_invalidate_the_answer() {
    let mut cache = SurfaceWindowCache::<u64>::default();
    cache.insert(7, entry(Some(3), 5, 2, 0));
    assert_eq!(cache.get(&7, 5, 2), Hit(Some(3)));
    // A stale model revision (workspace, minimise, destroy) or a changed managed set must not
    // answer from the cache, even though the surface id is unchanged.
    assert_eq!(cache.get(&7, 6, 2), Miss);
    assert_eq!(cache.get(&7, 5, 1), Miss);
    assert_eq!(cache.get(&8, 5, 2), Miss);
}

#[test]
fn invalidation_removes_one_surface_and_clear_removes_all() {
    let mut cache = SurfaceWindowCache::<u64>::default();
    cache.insert(7, entry(Some(3), 1, 2, 0));
    cache.insert(8, entry(None, 1, 2, 0));
    cache.invalidate(&7);
    assert_eq!(cache.get(&7, 1, 2), Miss);
    assert_eq!(cache.get(&8, 1, 2), Hit(None));
    cache.clear();
    assert_eq!(cache.get(&8, 1, 2), Miss);
    assert!(cache.is_empty());
}

#[test]
fn pending_x11_association_keeps_the_answer_provisional() {
    let mut cache = SurfaceWindowCache::<u64>::default();
    // An unassociated X11 surface can still be answered `None`; once it associates, that same
    // surface gains an owner without any model revision or window-count change.
    cache.insert(7, entry(None, 1, 2, 1));
    assert_eq!(cache.get(&7, 1, 2), Miss, "provisional answer is a miss");
    cache.insert(7, entry(Some(9), 1, 2, 0));
    assert_eq!(cache.get(&7, 1, 2), Hit(Some(9)));
}

#[test]
fn repeat_commits_do_not_rescan_managed_windows() {
    let mut cache = SurfaceWindowCache::<u64>::default();
    let mut scans = 0;
    let mut lookup = |key: u64, revision: u64, count: usize| -> Option<u64> {
        if let Hit(window) = cache.get(&key, revision, count) {
            return window;
        }
        scans += 1;
        let found = (key == 7).then_some(3);
        cache.insert(key, entry(found, revision, count, 0));
        found
    };
    for _ in 0..20 {
        assert_eq!(lookup(7, 1, 2), Some(3));
        assert_eq!(lookup(8, 1, 2), None);
    }
    assert_eq!(scans, 2, "one scan per distinct surface, repeats are O(1)");
}

#[test]
fn cache_is_bounded() {
    let mut cache = SurfaceWindowCache::<u64>::default();
    for key in 0..(SURFACE_WINDOW_CACHE_MAX as u64 + 5) {
        cache.insert(key, entry(Some(key + 100), 1, 2, 0));
    }
    assert!(cache.len() <= SURFACE_WINDOW_CACHE_MAX);
    // The oldest entries were dropped when the bound was hit.
    assert_eq!(cache.get(&0, 1, 2), Miss);
}
