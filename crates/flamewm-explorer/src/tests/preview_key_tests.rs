use super::*;

fn key_press(key: &str, text: Option<&str>, modifiers: &[&str]) -> UiKeyEvent {
    UiKeyEvent {
        phase: UiKeyPhase::Press,
        modifiers: modifiers.iter().map(|m| (*m).to_owned()).collect(),
        key: key.into(),
        text: text.map(str::to_owned),
    }
}

fn app_with_entries() -> ExplorerApp {
    let (tx, _rx) = mpsc::channel();
    let (scan_tx, _scan_rx) = mpsc::channel();
    let (chooser_tx, _chooser_rx) = mpsc::channel();
    let mut app = ExplorerApp::new(PathBuf::from("/tmp"), tx, scan_tx, chooser_tx);
    app.model.tab_mut().set_entries(vec![
        Entry::new(
            PathBuf::from("/tmp/a.txt"),
            "a.txt".into(),
            false,
            false,
            3,
            None,
        ),
        Entry::new(
            PathBuf::from("/tmp/b.txt"),
            "b.txt".into(),
            false,
            false,
            4,
            None,
        ),
    ]);
    app
}

fn select_file(app: &mut ExplorerApp, path: &str) {
    app.model.tab_mut().select_one(PathBuf::from(path));
}

#[test]
fn space_toggles_preview_for_single_file() {
    let mut app = app_with_entries();
    select_file(&mut app, "/tmp/a.txt");
    app.key_inner(&key_press("space", Some(" "), &[]));
    assert!(app.model.preview.open);
    assert_eq!(
        app.model.preview.target.as_ref().map(|e| e.path.clone()),
        Some(PathBuf::from("/tmp/a.txt"))
    );
    app.key_inner(&key_press("space", Some(" "), &[]));
    assert!(!app.model.preview.open);
    assert!(app.model.preview.content.is_none());
}

#[test]
fn space_with_edit_focus_inserts_text_and_does_not_open() {
    let mut app = app_with_entries();
    select_file(&mut app, "/tmp/a.txt");
    app.begin_edit(EditMode::Search, String::new(), None);
    app.key_inner(&key_press("space", Some(" "), &[]));
    assert_eq!(app.field.text, " ");
    assert!(app.edit.is_some());
    assert!(!app.model.preview.open);
}

#[test]
fn space_with_dialog_open_does_not_open_preview() {
    let mut app = app_with_entries();
    select_file(&mut app, "/tmp/a.txt");
    app.dialog = Some(Dialog::Confirm {
        title: "Move to trash?".into(),
        lines: Vec::new(),
        pending: Pending::Trash(Vec::new()),
    });
    app.key_inner(&key_press("space", Some(" "), &[]));
    assert!(!app.model.preview.open);
}

#[test]
fn ctrl_space_still_toggles_selection() {
    let mut app = app_with_entries();
    select_file(&mut app, "/tmp/a.txt");
    app.key_inner(&key_press("space", Some(" "), &["Ctrl"]));
    assert!(!app.model.preview.open);
    assert!(
        !app.model
            .tab()
            .selected_paths
            .contains(&PathBuf::from("/tmp/a.txt"))
    );
}

#[test]
fn escape_closes_preview_before_clearing_selection() {
    let mut app = app_with_entries();
    select_file(&mut app, "/tmp/a.txt");
    app.key_inner(&key_press("space", Some(" "), &[]));
    assert!(app.model.preview.open);
    app.key_inner(&key_press("escape", None, &[]));
    assert!(!app.model.preview.open);
    assert!(
        app.model
            .tab()
            .selected_paths
            .contains(&PathBuf::from("/tmp/a.txt"))
    );
}

#[test]
fn selection_change_reloads_and_clears_old_content() {
    let mut app = app_with_entries();
    select_file(&mut app, "/tmp/a.txt");
    app.key_inner(&key_press("space", Some(" "), &[]));
    app.model.preview.content = Some((
        app.model.preview.target.clone().unwrap(),
        Preview::Text(vec!["old".into()]),
    ));
    let second = app.model.tab().visible_nth(1).unwrap().path.clone();
    app.select_index(1, false);
    assert!(app.model.preview.open);
    assert_eq!(
        app.model.preview.target.as_ref().map(|e| e.path.clone()),
        Some(second)
    );
    assert!(app.model.preview.content.is_none());
}

#[test]
fn space_continues_typeahead_when_a_prefix_is_active() {
    let mut app = app_with_entries();
    select_file(&mut app, "/tmp/a.txt");
    app.typeahead("a");
    app.key_inner(&key_press("space", Some(" "), &[]));
    assert!(!app.model.preview.open);
    assert_eq!(app.typed, "a ");
}

#[test]
fn multi_selection_does_not_open_preview() {
    let mut app = app_with_entries();
    app.model.tab_mut().select_all_filtered();
    app.key_inner(&key_press("space", Some(" "), &[]));
    assert!(!app.model.preview.open);
}

#[test]
fn ctrl_w_on_the_last_tab_requests_window_close() {
    let mut app = app_with_entries();
    app.key_inner(&key_press("w", None, &["ctrl"]));
    assert_eq!(app.model.tabs.len(), 1);
    assert!(app.close_requested);
}

#[test]
fn ctrl_w_closes_a_tab_while_another_remains() {
    let mut app = app_with_entries();
    app.model.new_tab();
    app.key_inner(&key_press("w", None, &["ctrl"]));
    assert_eq!(app.model.tabs.len(), 1);
    assert!(!app.close_requested);
}

#[test]
fn ctrl_w_on_the_last_tab_does_not_close_during_a_file_operation() {
    let mut app = app_with_entries();
    app.busy = true;
    app.key_inner(&key_press("w", None, &["ctrl"]));
    assert_eq!(app.model.tabs.len(), 1);
    assert!(
        !app.close_requested,
        "a running transfer must not be cancelled by Ctrl+W"
    );
}
