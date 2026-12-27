use super::*;

fn tab_with(names: &[&str]) -> Tab {
    let mut tab = Tab::new(PathBuf::from("/tmp"));
    tab.set_entries(
        names
            .iter()
            .map(|n| Entry::new(PathBuf::from(n), (*n).to_string(), false, false, 0, None))
            .collect(),
    );
    tab
}

#[test]
fn cached_count_follows_query_and_listing_changes() {
    let mut tab = tab_with(&["Alpha.txt", "beta.rs", "ALPHABET"]);
    assert_eq!(tab.filtered_count(), 3);
    tab.search = "alpha".into();
    assert_eq!(tab.filtered_count(), 2);
    assert_eq!(
        tab.filtered_count(),
        2,
        "second call is served from the cache"
    );
    tab.set_entries(vec![Entry::new(
        PathBuf::from("x/alpha"),
        "alpha".into(),
        false,
        false,
        0,
        None,
    )]);
    assert_eq!(
        tab.filtered_count(),
        1,
        "a listing replacement invalidates the cache"
    );
    tab.extend_entries(vec![Entry::new(
        PathBuf::from("x/alphamo"),
        "alphamo".into(),
        false,
        false,
        0,
        None,
    )]);
    assert_eq!(tab.filtered_count(), 2, "an append invalidates the cache");
    assert!(tab.entry_for_path(Path::new("x/alphamo")).is_some());
    tab.clear_entries();
    assert!(
        tab.path_index.get_mut().is_none() && tab.filter_cache.get_mut().is_none(),
        "clearing a listing drops both indexes"
    );
    assert_eq!(tab.filtered_count(), 0);
}

#[test]
fn releasing_a_hidden_tab_drops_its_path_and_filter_indexes() {
    let mut tab = tab_with(&["Alpha.txt", "beta.rs"]);
    tab.search = "alpha".into();
    assert_eq!(tab.filtered_count(), 1);
    assert!(tab.entry_for_path(Path::new("beta.rs")).is_some());
    assert!(
        tab.path_index.get_mut().is_some(),
        "the lookup built the path index"
    );
    assert!(
        tab.filter_cache.get_mut().is_some(),
        "the count built the filter index"
    );
    tab.release_entries();
    assert!(
        tab.path_index.get_mut().is_none(),
        "a hidden tab keeps no copy of its paths"
    );
    assert!(
        tab.filter_cache.get_mut().is_none(),
        "a hidden tab keeps no match rows"
    );
    assert_eq!(tab.search, "alpha", "the query survives the release");
    assert_eq!(tab.filtered_count(), 0);
    assert!(tab.entry_for_path(Path::new("beta.rs")).is_none());
    tab.set_entries(vec![Entry::new(
        PathBuf::from("beta.rs"),
        "beta.rs".into(),
        false,
        false,
        0,
        None,
    )]);
    assert!(
        tab.entry_for_path(Path::new("beta.rs")).is_some(),
        "the next lookup rebuilds the index"
    );
    assert_eq!(tab.filtered_count(), 0, "beta.rs does not match alpha");
}

fn names(rows: &[&Entry]) -> Vec<String> {
    rows.iter().map(|entry| entry.name.clone()).collect()
}

#[test]
fn contains_lower_folds_ascii_and_non_ascii_text() {
    // ASCII: byte-wise fold, mixed case on either side, empty needle always matches.
    assert!(contains_lower("Alpha.txt", "alpha"));
    assert!(contains_lower("Alpha.txt", "ALPHA.TXT"));
    assert!(contains_lower("AlPhA", "pH"));
    assert!(contains_lower("alpha", ""));
    assert!(contains_lower("", ""));
    assert!(!contains_lower("alp", "alpha"));
    assert!(!contains_lower("", "a"));
    assert!(!contains_lower("beta", "alpha"));
    // Non-ASCII: folds per character on both sides, no lowercase copy.
    assert!(contains_lower("Ärger.txt", "ärger"));
    assert!(contains_lower("ÄRGER.TXT", "ärger"));
    assert!(contains_lower("CAFÉ.md", "café"));
    assert!(contains_lower("mixedÉcase", "dÉC"));
    assert!(contains_lower("Ñandú", "ñand"));
    assert!(!contains_lower("Ñandú", "nand"));
    // Mixed: a non-ASCII name against an ASCII needle, and the reverse.
    assert!(contains_lower("Ésprit", "s"));
    assert!(!contains_lower("ABC", "é"));
    assert!(!contains_lower("é", "éé"));
}

#[test]
fn filtered_index_slices_follow_query_order_and_listing() {
    let mut tab = tab_with(&["a1", "b2", "a3", "c4", "a5"]);
    tab.search = "a".into();
    assert_eq!(tab.filtered_count(), 3);
    assert_eq!(names(&tab.visible_slice(1, 2)), ["a3", "a5"]);
    assert_eq!(names(&tab.visible_slice(2, 5)), ["a5"]);
    assert_eq!(tab.visible_slice(3, 5).len(), 0);
    assert_eq!(tab.visible_window(2).len(), 2);
    assert_eq!(tab.visible_nth(1).map(|e| e.name.as_str()), Some("a3"));
    assert!(tab.visible_nth(3).is_none());
    assert_eq!(tab.visible_index_of(Path::new("a5")), Some(2));
    assert_eq!(tab.visible_index_of(Path::new("b2")), None);
    assert_eq!(
        tab.entry_for_path(Path::new("c4")).map(|e| e.name.as_str()),
        Some("c4")
    );

    tab.search = "b".into();
    assert_eq!(names(&tab.visible_slice(0, 9)), ["b2"]);
    assert_eq!(tab.visible_index_of(Path::new("a1")), None);
}

#[test]
fn filtered_index_is_rebuilt_after_a_sort() {
    let mut tab = tab_with(&["a1", "b2", "a3", "c4", "a5"]);
    tab.search = "a".into();
    assert_eq!(tab.visible_index_of(Path::new("a1")), Some(0));
    let sort = view::ColumnSort {
        descending: true,
        ..view::ColumnSort::default()
    };
    tab.sort_entries(sort);
    let expected: Vec<String> = tab
        .entries
        .iter()
        .filter(|entry| contains_lower(&entry.name, "a"))
        .map(|entry| entry.name.clone())
        .collect();
    assert_eq!(names(&tab.visible_slice(0, 9)), expected);
    assert_eq!(
        tab.visible_index_of(Path::new("a1")),
        expected.iter().position(|name| name == "a1"),
        "the cached index follows the sorted rows"
    );
    assert_eq!(
        tab.visible_nth(0).map(|e| e.name.clone()),
        expected.first().cloned()
    );
}
