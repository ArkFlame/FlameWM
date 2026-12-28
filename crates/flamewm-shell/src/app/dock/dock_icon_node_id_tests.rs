use super::{catalog_idle_stale, dock_icon_node_id};

#[test]
fn icon_ids_match_the_slot_format_for_table_and_overflow() {
    assert_eq!(dock_icon_node_id(0), "dock-slot-1-icon");
    assert_eq!(dock_icon_node_id(31), "dock-slot-32-icon");
    assert_eq!(dock_icon_node_id(32), "dock-slot-33-icon");
}

#[test]
fn unchanged_catalog_revision_skips_the_fetch() {
    // Same revision as the snapshot the dock was built from: no refetch, not stale.
    assert_eq!(
        catalog_idle_stale(true, Some(4), true, Some(4)),
        Some(false)
    );
    // Revision moved: the caller must fetch and compare.
    assert_eq!(catalog_idle_stale(true, Some(4), true, Some(5)), None);
    // Never built from a catalog yet: must fetch.
    assert_eq!(catalog_idle_stale(false, None, true, Some(0)), None);
    // Catalog became unready while the dock still holds a snapshot: stale, no fetch needed.
    assert_eq!(catalog_idle_stale(true, Some(4), false, None), Some(true));
    assert_eq!(catalog_idle_stale(false, None, false, None), Some(false));
}
