use super::*;
use std::collections::HashSet;
use std::path::Path;

/// A recursive-search hit under `/tmp/root/sub`, outside the listed folder `/tmp/root`.
fn hit_entry(name: &str) -> Entry {
    Entry::new(
        PathBuf::from(format!("/tmp/root/sub/{name}")),
        name.to_string(),
        false,
        false,
        0,
        None,
    )
}

/// The first `count` hits, named `hit-00`, `hit-01`, ...
fn hits(count: usize) -> Vec<Entry> {
    (0..count)
        .map(|i| hit_entry(&format!("hit-{i:02}")))
        .collect()
}

fn hit_path(index: usize) -> PathBuf {
    PathBuf::from(format!("/tmp/root/sub/hit-{index:02}"))
}

/// The listed folder `/tmp/root`, with two rows: `f0` and `f1`.
fn folder_tab() -> Tab {
    let mut tab = Tab::new(PathBuf::from("/tmp/root"));
    tab.set_entries(
        ["f0", "f1"]
            .iter()
            .map(|name| {
                Entry::new(
                    PathBuf::from(format!("/tmp/root/{name}")),
                    (*name).to_string(),
                    false,
                    false,
                    0,
                    None,
                )
            })
            .collect(),
    );
    tab
}

#[test]
fn wheel_and_auto_scroll_reach_every_hit_past_the_folder_count() {
    let rows = 10;
    // The folder has two rows, the search shows fifty hits: the window must follow the hits.
    let mut tab = folder_tab();
    tab.set_search_rows(Some(hits(50)));
    assert_eq!(tab.filtered_count(), 50);
    tab.scroll_by(3, rows);
    assert_eq!(tab.window_start(rows), 3);
    assert_eq!(tab.visible_window(rows)[0].name, "hit-03");
    tab.scroll_by(1000, rows);
    assert_eq!(tab.window_start(rows), 40);
    assert_eq!(tab.visible_window(rows)[rows - 1].name, "hit-49");
    tab.scroll_by(-1000, rows);
    assert_eq!(tab.window_start(rows), 0);

    // An empty folder: a wheel step still moves through the hits.
    let mut empty = Tab::new(PathBuf::from("/tmp/root"));
    empty.set_search_rows(Some(hits(50)));
    empty.scroll_by(5, rows);
    assert_eq!(empty.window_start(rows), 5);
}

#[test]
fn select_all_invert_and_range_act_on_the_shown_hits_only() {
    let mut tab = folder_tab();
    tab.set_search_rows(Some(hits(5)));

    tab.select_all_filtered();
    let every_hit: HashSet<PathBuf> = hits(5).iter().map(|entry| entry.path.clone()).collect();
    assert_eq!(tab.selected_paths, every_hit);
    assert_eq!(tab.selected, Some(hit_path(0)));

    tab.select_one(hit_path(1));
    tab.invert_selection_filtered();
    assert_eq!(tab.selected_paths.len(), 4);
    assert!(!tab.selected_paths.contains(&hit_path(1)));
    assert!(
        tab.selected_paths
            .iter()
            .all(|path| path.starts_with("/tmp/root/sub"))
    );

    tab.select_one(hit_path(1));
    tab.select_range_to(hit_path(3));
    assert_eq!(
        tab.selected_paths,
        [hit_path(1), hit_path(2), hit_path(3)]
            .into_iter()
            .collect::<HashSet<_>>()
    );
}

#[test]
fn row_lookups_and_typeahead_follow_the_shown_hits() {
    let mut tab = folder_tab();
    tab.set_search_rows(Some(hits(5)));
    assert_eq!(
        tab.visible_nth(0).map(|entry| entry.name.as_str()),
        Some("hit-00")
    );
    assert!(tab.visible_nth(5).is_none());
    assert_eq!(tab.visible_index_of(&hit_path(3)), Some(3));
    assert_eq!(tab.visible_index_of(Path::new("/tmp/root/f0")), None);
    // The match must land on a shown hit, never on a folder row hidden by the results.
    let matched = tab
        .typeahead_match("hit-04", 0)
        .and_then(|index| tab.visible_nth(index));
    assert_eq!(matched.map(|entry| entry.name.as_str()), Some("hit-04"));
    assert_eq!(tab.typeahead_match("f0", 0), None);
    assert_eq!(
        tab.entry_for_path(&hit_path(2))
            .map(|entry| entry.name.as_str()),
        Some("hit-02")
    );
    assert!(tab.entry_for_path(Path::new("/tmp/root/f0")).is_none());
}

#[test]
fn rubber_band_selects_hits_in_the_results_window() {
    let rows = 5;
    let mut tab = folder_tab();
    tab.set_search_rows(Some(hits(6)));
    tab.band_begin(false);
    tab.band_update(Some((1, 2)), rows);
    tab.band_release(Some((1, 2)), rows);
    assert_eq!(
        tab.selected_paths,
        [hit_path(1), hit_path(2)]
            .into_iter()
            .collect::<HashSet<_>>()
    );
    assert_eq!(tab.selected, Some(hit_path(1)));
}

#[test]
fn selection_keeps_only_rows_the_pane_still_shows() {
    let mut tab = folder_tab();

    // A folder row selected before a search that does not show it is dropped.
    tab.select_one(PathBuf::from("/tmp/root/f0"));
    tab.set_search_rows(Some(hits(3)));
    assert!(tab.selected_paths.is_empty());
    assert_eq!(tab.selected, None);

    // A hit selected in the results is dropped when the results go away: it is not in the folder.
    tab.select_one(hit_path(2));
    tab.set_search_rows(None);
    assert!(tab.selected_paths.is_empty());
    assert_eq!(tab.selected, None);

    // A listed folder row stays selected while no search is shown.
    tab.select_one(PathBuf::from("/tmp/root/f1"));
    tab.set_search_rows(None);
    assert_eq!(tab.selected_paths.len(), 1);

    // A hit that a later edit removes from the results is dropped; the focus moves to a row still shown.
    tab.set_search_rows(Some(hits(3)));
    tab.select_one(hit_path(1));
    tab.toggle_selection(hit_path(2));
    tab.edit_search_rows(|rows| rows.retain(|entry| entry.name != "hit-02"));
    assert_eq!(
        tab.selected_paths,
        [hit_path(1)].into_iter().collect::<HashSet<_>>()
    );
    assert_eq!(tab.selected, Some(hit_path(1)));
}

#[test]
fn leaving_a_tab_drops_the_search_results_it_ran() {
    let mut model = Explorer::new(PathBuf::from("/tmp/root"));
    model.new_tab();
    model.tab_mut().set_search_rows(Some(hits(3)));
    // Switching away from the tab that ran the search must clear its results, not just hide them.
    assert!(model.switch_tab(0));
    assert_eq!(model.tab().path(), Path::new("/tmp/root"));
    assert_eq!(model.tab().filtered_count(), 0);
    assert!(model.switch_tab(1));
    assert!(model.tab().search_rows().is_none());
}

/// A listed folder `/tmp/root` with one row per name.
fn listing_tab(names: &[&str]) -> Tab {
    let mut tab = Tab::new(PathBuf::from("/tmp/root"));
    tab.set_entries(
        names
            .iter()
            .map(|name| {
                Entry::new(
                    PathBuf::from(format!("/tmp/root/{name}")),
                    (*name).to_string(),
                    false,
                    false,
                    0,
                    None,
                )
            })
            .collect(),
    );
    tab
}

#[test]
fn wildcard_pattern_matches_names_case_insensitively() {
    let matches = |pattern: &str, name: &str| {
        crate::view::wildcard_matches(&crate::view::fold_wildcard(pattern), name)
    };
    assert!(matches("*.png", "photo.PNG"));
    assert!(matches("*.png", ".png"));
    assert!(!matches("*.png", "png.txt"));
    assert!(matches("a?c", "abc"));
    assert!(!matches("a?c", "ac"));
    assert!(!matches("a?c", "abbc"));
    assert!(matches("*", "anything"));
    assert!(matches("a*", "a"));
    assert!(matches("h*o*x", "hello-box"));
    assert!(!matches("*x*y", "xa"));
    assert!(!matches("*.png", "photo.png.bak"));
    assert!(matches("ÄB*", "äbc"));
    // A literal `*` in a name is matched by `*` like any other run, and `?` never matches nothing.
    assert!(matches("*", "*"));
    assert!(!matches("?", ""));
}

#[test]
fn pattern_select_adds_matching_rows_and_keeps_the_rest() {
    let mut tab = listing_tab(&["a.png", "b.txt", "c.PNG", "d.png"]);
    assert_eq!(tab.select_matching_filtered("*.png"), 3);
    let expected: HashSet<PathBuf> = ["a.png", "c.PNG", "d.png"]
        .iter()
        .map(|name| PathBuf::from(format!("/tmp/root/{name}")))
        .collect();
    assert_eq!(tab.selected_paths, expected);
    // Focus lands on the first match when nothing was focused.
    assert_eq!(tab.selected, Some(PathBuf::from("/tmp/root/a.png")));

    // A second pattern adds to the selection rather than replacing it.
    assert_eq!(tab.select_matching_filtered("b*"), 1);
    assert_eq!(tab.selected_paths.len(), 4);

    // A pattern with no match changes nothing.
    assert_eq!(tab.select_matching_filtered("*.zip"), 0);
    assert_eq!(tab.selected_paths.len(), 4);
}

#[test]
fn pattern_select_touches_only_the_rows_the_search_shows() {
    let mut tab = listing_tab(&["a.png", "b.png"]);
    tab.set_search_rows(Some(vec![hit_entry("x.png"), hit_entry("y.txt")]));
    // The listing's `a.png` and `b.png` are hidden by the search, so they stay unselected.
    assert_eq!(tab.select_matching_filtered("*.png"), 1);
    assert_eq!(
        tab.selected_paths,
        [hit_path_named("x.png")]
            .into_iter()
            .collect::<HashSet<_>>()
    );
}

fn hit_path_named(name: &str) -> PathBuf {
    PathBuf::from(format!("/tmp/root/sub/{name}"))
}
