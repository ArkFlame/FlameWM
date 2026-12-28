use super::*;
use std::collections::HashSet;

fn key_press(key: &str, text: Option<&str>, modifiers: &[&str]) -> UiKeyEvent {
    UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: modifiers.iter().map(|m| (*m).to_owned()).collect(),
        key: key.into(),
        text: text.map(str::to_owned),
    }
}

/// An app whose folder `/tmp/root` lists `f0` and `f1`, and whose search shows fifty hits under `/tmp/root/sub`.
fn app_with_search_hits() -> (ExplorerApp, HashSet<PathBuf>) {
    let (tx, _rx) = mpsc::channel();
    let (scan_tx, _scan_rx) = mpsc::channel();
    let (chooser_tx, _chooser_rx) = mpsc::channel();
    let mut app = ExplorerApp::new(PathBuf::from("/tmp/root"), tx, scan_tx, chooser_tx);
    app.model.tab_mut().set_entries(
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
    let hits: Vec<Entry> = (0..50)
        .map(|i| {
            let name = format!("hit-{i:02}");
            Entry::new(
                PathBuf::from(format!("/tmp/root/sub/{name}")),
                name,
                false,
                false,
                0,
                None,
            )
        })
        .collect();
    let shown: HashSet<PathBuf> = hits.iter().map(|entry| entry.path.clone()).collect();
    app.model.tab_mut().set_search_rows(Some(hits));
    (app, shown)
}

/// Every selected path and the focus must be a row the pane shows: a hidden folder row must never be acted on.
fn assert_within_shown(app: &ExplorerApp, shown: &HashSet<PathBuf>) {
    let tab = app.model.tab();
    for path in &tab.selected_paths {
        assert!(
            shown.contains(path),
            "hidden row selected during search: {}",
            path.display()
        );
    }
    if let Some(focus) = &tab.selected {
        assert!(
            shown.contains(focus),
            "hidden row focused during search: {}",
            focus.display()
        );
    }
}

#[test]
fn ctrl_a_during_search_selects_only_shown_hits() {
    let (mut app, shown) = app_with_search_hits();
    app.key_inner(&key_press("a", None, &["ctrl"]));
    assert_eq!(app.model.tab().selected_paths.len(), 50);
    assert_within_shown(&app, &shown);
}

#[test]
fn arrow_down_during_search_never_selects_a_folder_row() {
    let (mut app, shown) = app_with_search_hits();
    app.key_inner(&key_press("a", None, &["ctrl"]));
    app.key_inner(&key_press("down", None, &[]));
    assert_within_shown(&app, &shown);
    assert!(
        app.model.tab().selected.is_some(),
        "focus should stay on a shown hit"
    );
}

#[test]
fn end_and_home_during_search_stay_on_shown_hits() {
    // Home and End arrive as keysyms (see the key table in `key_inner_action`), not as names.
    let (mut app, shown) = app_with_search_hits();
    app.key_inner(&key_press("keysym(0xff57)", None, &[]));
    assert_within_shown(&app, &shown);
    assert_eq!(
        app.model.tab().selected,
        Some(PathBuf::from("/tmp/root/sub/hit-49"))
    );
    app.key_inner(&key_press("keysym(0xff50)", None, &[]));
    assert_within_shown(&app, &shown);
    assert_eq!(
        app.model.tab().selected,
        Some(PathBuf::from("/tmp/root/sub/hit-00"))
    );
}
