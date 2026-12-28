use super::catalog_snapshot_stale;
use std::sync::Arc;

#[test]
fn same_catalog_snapshot_is_not_stale() {
    let snapshot = Arc::new(7_u32);
    assert!(!catalog_snapshot_stale(
        Some(&snapshot),
        Some(&snapshot.clone())
    ));
}

#[test]
fn refreshed_catalog_snapshot_is_stale_even_when_equal_in_content() {
    let built = Arc::new(7_u32);
    let refreshed = Arc::new(7_u32);
    assert!(catalog_snapshot_stale(Some(&built), Some(&refreshed)));
}

#[test]
fn catalog_becoming_ready_or_unready_is_stale() {
    let snapshot = Arc::new(7_u32);
    assert!(catalog_snapshot_stale(None, Some(&snapshot)));
    assert!(catalog_snapshot_stale(Some(&snapshot), None));
    assert!(!catalog_snapshot_stale::<u32>(None, None));
}
